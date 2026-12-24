//! One credential-redaction engine and one runtime secret registry
//! (`main/shared/redaction.ts` and `renderer/shared/credential-tokens.ts`) for text that leaves
//! its trust boundary: Bot error cards, model prompts, diagnostics, forked subagent context,
//! Git/GitHub errors and child-process stderr.
//!
//! Order matters: private-key blocks, registered runtime secrets, keyed assignments,
//! Authorization schemes, self-identifying vendor tokens, then URL credentials.
//!
//! The TS patterns use lookarounds. Here each one is a linear-time `regex` match plus an explicit
//! boundary check, so untrusted text can never make a redaction backtrack.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::Regex;

use crate::js::{is_js_whitespace, trim};

/// JavaScript's `\s`, as class members. Patterns here write it as `[\s]`.
const JS_WHITESPACE: &str = r"\t-\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

fn compact(pattern: &str) -> Regex {
    let pattern = &pattern.replace(r"\s", JS_WHITESPACE);
    // Every pattern in this module is a compile-time constant; an empty fallback keeps the
    // function total without a panic path if one were ever mistyped.
    Regex::new(pattern).unwrap_or_else(|_| {
        Regex::new("$^").unwrap_or_else(|_| {
            // `$^` is always a valid regex.
            Regex::new(r"\A\z").unwrap_or_else(|_| unreachable!())
        })
    })
}

struct Patterns {
    private_key: Regex,
    unterminated_private_key: Regex,
    /// The name and separator of a keyed assignment; the value is scanned by hand.
    keyed_prefix: Regex,
    leading_scheme: Regex,
    authorization_scheme: Regex,
    google_oauth: Regex,
    bare_token: Regex,
    url_userinfo: Regex,
    url_secret_query: Regex,
    already_masked: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| Patterns {
        private_key: compact(
            r"(?i)-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----(?s:.*?)-----END (?:[^-\n]+ )?PRIVATE KEY-----",
        ),
        // The tail of a cut-off block is still key material.
        unterminated_private_key: compact(r"(?i)-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----(?s:.*)\z"),
        keyed_prefix: compact(concat!(
            r"(?i)(?:access[._ -]?token|api[._ -]?key|authorization",
            r"|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)",
            r"|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url",
            r"|db[._ -]?url|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password",
            r"|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?",
            r"|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key|token)",
            r#"[\s]*(?:["']?[\s]*:[\s]*|=[\s]*)"#,
        )),
        leading_scheme: compact(r"(?i)^(Basic|Bearer)[\s]*[:=]?[\s]+"),
        authorization_scheme: compact(r"(?i)(Basic|Bearer)[\s]*[:=]?[\s]+([A-Za-z0-9._~+/=-]{4,})"),
        google_oauth: compact(r"ya29\.[A-Za-z0-9._-]{4,}|1//[A-Za-z0-9._-]{20,}"),
        bare_token: compact(concat!(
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
        )),
        url_userinfo: compact(r"(?i)([a-z][a-z0-9+.-]*://)([^/@\s]+)@"),
        url_secret_query: compact(concat!(
            r"(?i)([?&](?:access_token|auth|client_id|code|code_challenge|code_verifier|key|password",
            r#"|private_token|signature|state|token)=)[^&\s"'<>]+"#,
        )),
        already_masked: compact(r#"(?i)^["']?(?:\*{3,}|\[(?:redacted|withheld|credential redacted)\])"#),
    });
    &PATTERNS
}

const MIN_REGISTERED_SECRET_LENGTH: usize = 8;
const MIN_DICTIONARY_WORD_LENGTH: usize = 16;
const IGNORED_SECRET_LITERALS: [&str; 18] = [
    "true",
    "false",
    "null",
    "none",
    "undefined",
    "auto",
    "automatic",
    "automatically",
    "bearer",
    "basic",
    "default",
    "development",
    "disabled",
    "enabled",
    "oauth",
    "production",
    "staging",
    "testing",
];
/// The group [`register_secret_values`] callers use when no narrower owner exists.
pub const DEFAULT_SECRET_GROUP: &str = "__default__";

/// Encoded shapes of a set of raw secrets, ready to be replaced in text. Deliberately not `Debug`.
#[derive(Default)]
pub struct SecretForms {
    /// Longest first, so one secret that contains another is removed whole. A percent-encoded
    /// literal has a pattern beside it, because its hex digits may appear in either case.
    entries: Vec<(String, Option<Regex>)>,
}

impl SecretForms {
    /// Every form of every raw value that has at least `min_length` UTF-16 units.
    pub fn new<'a>(raw: impl IntoIterator<Item = &'a str>, min_length: usize) -> Self {
        let mut literals = BTreeSet::new();
        for value in raw.into_iter().filter(|value| !value.is_empty()) {
            literals.insert(value.to_owned());
            literals.extend(encoded_forms(value).into_iter().filter(|form| utf16_len(form) >= min_length.max(1)));
        }
        let mut literals: Vec<String> = literals.into_iter().collect();
        literals.sort_by(|a, b| utf16_len(b).cmp(&utf16_len(a)).then_with(|| a.cmp(b)));
        let entries = literals.into_iter().map(|literal| {
            let pattern = percent_encoded_pattern(&literal);
            (literal, pattern)
        });
        Self { entries: entries.collect() }
    }

    pub fn redact(&self, text: &str, placeholder: &str) -> String {
        let mut redacted = text.to_owned();
        for (literal, pattern) in &self.entries {
            if redacted.contains(literal.as_str()) {
                redacted = redacted.replace(literal.as_str(), placeholder);
            }
            if let Some(pattern) = pattern
                && let std::borrow::Cow::Owned(next) = pattern.replace_all(&redacted, regex::NoExpand(placeholder))
            {
                redacted = next;
            }
        }
        redacted
    }

    /// The byte offset where `text` ends in the unfinished beginning of a secret, if it does.
    fn partial_suffix(&self, text: &str) -> Option<usize> {
        self.entries
            .iter()
            .filter_map(|(literal, _)| {
                // Longest prefix first. A few characters say nothing about the secret.
                literal
                    .char_indices()
                    .skip(MIN_PARTIAL_SECRET_CHARS)
                    .map(|(end, _)| &literal[..end])
                    .filter(|prefix| text.ends_with(prefix))
                    .map(|prefix| text.len() - prefix.len())
                    .last()
            })
            .min()
    }
}

const MIN_PARTIAL_SECRET_CHARS: usize = 3;

fn utf16_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn percent_encode(value: &str, plain: &[u8], space_as_plus: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || plain.contains(&byte) {
            out.push(char::from(byte));
        } else if byte == b' ' && space_as_plus {
            out.push('+');
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `encodeURIComponent(value)`.
pub fn encode_uri_component(value: &str) -> String {
    percent_encode(value, b"-_.!~*'()", false)
}

/// One value of `new URLSearchParams(…).toString()`.
pub fn encode_query_value(value: &str) -> String {
    percent_encode(value, b"*-._", true)
}

fn encoded_forms(raw: &str) -> [String; 5] {
    let json = serde_json::to_string(raw).unwrap_or_default();
    let json = json.strip_prefix('"').and_then(|json| json.strip_suffix('"')).unwrap_or_default().to_owned();
    let base64 = BASE64.encode(raw.as_bytes());
    let base64url = base64.replace('+', "-").replace('/', "_").trim_end_matches('=').to_owned();
    [json, encode_uri_component(raw), encode_query_value(raw), base64, base64url]
}

/// A pattern for `literal` whose percent escapes match in either hex case; `None` without escapes.
fn percent_encoded_pattern(literal: &str) -> Option<Regex> {
    let mut source = String::new();
    let mut found = false;
    let mut rest = literal;
    while let Some(at) = rest.find('%') {
        source.push_str(&regex::escape(&rest[..at]));
        let bytes = rest.as_bytes();
        if bytes.get(at + 1).is_some_and(u8::is_ascii_hexdigit) && bytes.get(at + 2).is_some_and(u8::is_ascii_hexdigit)
        {
            found = true;
            source.push_str(&format!("%(?i:{})", &rest[at + 1..at + 3]));
            rest = &rest[at + 3..];
        } else {
            source.push('%');
            rest = &rest[at + 1..];
        }
    }
    if !found {
        return None;
    }
    source.push_str(&regex::escape(rest));
    Regex::new(&source).ok()
}

#[derive(Default)]
struct SecretRegistry {
    groups: BTreeMap<String, BTreeSet<String>>,
    compiled: Option<Arc<SecretForms>>,
}

/// The one runtime registry of the process. It holds values only while their owner is live.
static REGISTRY: LazyLock<RwLock<SecretRegistry>> = LazyLock::new(RwLock::default);

fn registerable_secret(value: &str) -> Option<String> {
    static LETTERS: LazyLock<Regex> = LazyLock::new(|| compact(r"^\p{L}+$"));
    let trimmed = trim(value);
    let length = utf16_len(trimmed);
    if length < MIN_REGISTERED_SECRET_LENGTH || IGNORED_SECRET_LITERALS.contains(&trimmed.to_lowercase().as_str()) {
        return None;
    }
    // A short dictionary-like word would replace that word everywhere in prose; keep only opaque
    // values and long passphrases.
    if length < MIN_DICTIONARY_WORD_LENGTH && LETTERS.is_match(trimmed) {
        return None;
    }
    let distinct: HashSet<char> = trimmed.chars().collect();
    (distinct.len() > 1).then(|| trimmed.to_owned())
}

/// `registerSecretValues`: append opaque runtime secrets to a group. Short values, common words
/// and configuration literals are skipped.
pub fn register_secret_values<S: AsRef<str>>(group: &str, values: impl IntoIterator<Item = S>) {
    let next: Vec<String> = values.into_iter().filter_map(|value| registerable_secret(value.as_ref())).collect();
    if next.is_empty() {
        return;
    }
    let mut registry = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    let target = registry.groups.entry(group.to_owned()).or_default();
    let before = target.len();
    target.extend(next);
    if target.len() != before {
        registry.compiled = None;
    }
}

/// `replaceSecretGroup`: replace every secret of a named group (token rotation). No usable value
/// removes the group, so stale credentials never linger.
pub fn replace_secret_group<S: AsRef<str>>(group: &str, values: impl IntoIterator<Item = S>) {
    let next: BTreeSet<String> = values.into_iter().filter_map(|value| registerable_secret(value.as_ref())).collect();
    let mut registry = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    if registry.groups.get(group).map_or(next.is_empty(), |existing| *existing == next) {
        return;
    }
    if next.is_empty() {
        registry.groups.remove(group);
    } else {
        registry.groups.insert(group.to_owned(), next);
    }
    registry.compiled = None;
}

/// Remove a named group.
pub fn clear_secret_group(group: &str) {
    replace_secret_group(group, std::iter::empty::<&str>());
}

fn registered_forms() -> Option<Arc<SecretForms>> {
    {
        let registry = REGISTRY.read().unwrap_or_else(PoisonError::into_inner);
        if registry.groups.is_empty() {
            return None;
        }
        if let Some(compiled) = &registry.compiled {
            return Some(Arc::clone(compiled));
        }
    }
    let mut registry = REGISTRY.write().unwrap_or_else(PoisonError::into_inner);
    let SecretRegistry { groups, compiled } = &mut *registry;
    Some(Arc::clone(compiled.get_or_insert_with(|| {
        Arc::new(SecretForms::new(groups.values().flatten().map(String::as_str), MIN_REGISTERED_SECRET_LENGTH))
    })))
}

/// `redactRegisteredSecrets`: replace every registered runtime secret form.
pub fn redact_registered_secrets(text: &str, placeholder: &str) -> String {
    match registered_forms() {
        Some(forms) if !text.is_empty() => forms.redact(text, placeholder),
        _ => text.to_owned(),
    }
}

/// Mask the beginning of a registered secret that `text` was cut in the middle of. Only for text
/// that ends at a forced cut: elsewhere a matching ending is a coincidence.
pub fn redact_cut_secret(text: &str, placeholder: &str) -> String {
    match registered_forms().and_then(|forms| forms.partial_suffix(text)) {
        Some(at) => format!("{}{placeholder}", &text[..at]),
        None => text.to_owned(),
    }
}

/// `RedactTextOptions`. Placeholders left `None` fall back to `placeholder`.
#[derive(Debug, Clone, Copy)]
pub struct RedactOptions<'a> {
    /// Tokens, private keys and registered runtime secrets.
    pub placeholder: &'a str,
    /// Keyed assignment values (`key=value`).
    pub assignment_placeholder: Option<&'a str>,
    /// Bearer/Basic authorization values.
    pub authorization_placeholder: Option<&'a str>,
    /// Keep the `Bearer `/`Basic ` word in front of the placeholder.
    pub preserve_auth_scheme: bool,
    /// URL userinfo and secret query values.
    pub url_placeholder: Option<&'a str>,
    /// Mask URL userinfo and secret query parameters.
    pub redact_urls: bool,
    /// Mask registered runtime secrets.
    pub include_registered_secrets: bool,
}

impl Default for RedactOptions<'_> {
    fn default() -> Self {
        Self {
            placeholder: "[REDACTED]",
            assignment_placeholder: None,
            authorization_placeholder: None,
            preserve_auth_scheme: false,
            url_placeholder: None,
            redact_urls: true,
            include_registered_secrets: true,
        }
    }
}

/// Replace matches of `pattern` that `accept` a boundary, scanning on from the next character of a
/// refused match as a JavaScript lookbehind does. `render` returns the end of the replaced span and
/// its replacement, or `None` to leave the match alone.
fn replace_checked(
    text: &str,
    pattern: &Regex,
    accept: impl Fn(Option<char>, Option<char>) -> bool,
    mut render: impl FnMut(&regex::Captures<'_>, usize) -> Option<(usize, String)>,
) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut search) = (0usize, 0usize);
    while let Some(captures) = pattern.captures_at(text, search) {
        let Some(found) = captures.get(0) else { break };
        let before = text[..found.start()].chars().next_back();
        let after = text[found.end()..].chars().next();
        let rendered = if accept(before, after) { render(&captures, found.end()) } else { None };
        match rendered {
            Some((end, replacement)) => {
                out.push_str(&text[copied..found.start()]);
                out.push_str(&replacement);
                copied = end;
                search = end;
            }
            None => search = found.start() + text[found.start()..].chars().next().map_or(1, char::len_utf8),
        }
        if search > text.len() {
            break;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn is_alnum(ch: Option<char>) -> bool {
    ch.is_some_and(|ch| ch.is_ascii_alphanumeric())
}

/// The end of a run of bare value characters: up to whitespace, `,;<>`, or a new `&name=`.
fn bare_value_end(text: &str, start: usize) -> usize {
    for (offset, ch) in text[start..].char_indices() {
        let at = start + offset;
        if is_js_whitespace(ch) || matches!(ch, ',' | ';' | '<' | '>') {
            return at;
        }
        if ch == '&' {
            let name = text[at + 1..]
                .bytes()
                .take_while(|byte| byte.is_ascii_alphanumeric() || b"_.%+-".contains(byte))
                .count();
            if name > 0 && text.as_bytes().get(at + 1 + name) == Some(&b'=') {
                return at;
            }
        }
    }
    text.len()
}

fn quoted_value_end(text: &str, start: usize) -> Option<usize> {
    let mut chars = text[start..].char_indices();
    let (_, quote) = chars.next().filter(|(_, ch)| matches!(ch, '"' | '\''))?;
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\' {
            // `\\.` does not cross a line end.
            chars.next().filter(|(_, ch)| !matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}'))?;
        } else if ch == quote {
            return Some(start + offset + 1);
        }
    }
    None
}

/// The end of the value of a keyed assignment, or `None` when nothing follows the separator.
fn keyed_value_end(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start..];
    let scheme = [5usize, 6]
        .into_iter()
        .zip(["basic", "bearer"])
        .find(|(length, name)| rest.get(..*length).is_some_and(|head| head.eq_ignore_ascii_case(name)));
    if let Some((length, _)) = scheme {
        let skip = |from: usize| from + text[from..].len() - text[from..].trim_start_matches(is_js_whitespace).len();
        let gap = skip(start + length);
        let separator = text[gap..].starts_with([':', '=']);
        let value = if separator { skip(gap + 1) } else { gap };
        let end = bare_value_end(text, value);
        if end > value {
            return Some(end);
        }
        if separator {
            return Some(gap + 1);
        }
    }
    if let Some(end) = quoted_value_end(text, start) {
        return Some(end);
    }
    let end = bare_value_end(text, start);
    (end > start).then_some(end)
}

fn redact_keyed_assignments(text: &str, options: &RedactOptions<'_>) -> String {
    let patterns = patterns();
    let boundary = |before: Option<char>, _| !is_alnum(before) && !matches!(before, Some('_' | '-'));
    // A masked value (`****d974`) stays readable, and is stepped over whole.
    replace_checked(text, &patterns.keyed_prefix, boundary, |captures, value_start| {
        let end = keyed_value_end(text, value_start)?;
        let prefix = &captures[0];
        let value = &text[value_start..end];
        if patterns.already_masked.is_match(value) {
            return Some((end, format!("{prefix}{value}")));
        }
        let scheme = patterns.leading_scheme.captures(value).filter(|_| options.preserve_auth_scheme);
        let replacement = match scheme {
            Some(scheme) => {
                let mask = options.authorization_placeholder.unwrap_or(options.placeholder);
                format!("{prefix}{} {mask}", &scheme[1])
            }
            None => format!("{prefix}{}", options.assignment_placeholder.unwrap_or(options.placeholder)),
        };
        Some((end, replacement))
    })
}

fn redact_authorization_schemes(text: &str, options: &RedactOptions<'_>) -> String {
    let patterns = patterns();
    let mask = options.authorization_placeholder.unwrap_or(options.placeholder);
    replace_checked(
        text,
        &patterns.authorization_scheme,
        |before, _| !is_alnum(before),
        |captures, end| {
            if patterns.already_masked.is_match(&captures[2]) {
                return Some((end, captures[0].to_owned()));
            }
            Some((end, if options.preserve_auth_scheme { format!("{} {mask}", &captures[1]) } else { mask.to_owned() }))
        },
    )
}

/// `redactBareCredentialTokens`: self-identifying credential shapes.
pub fn redact_bare_credential_tokens(text: &str, replacement: &str) -> String {
    let boundary = |before, after| !is_alnum(before) && !is_alnum(after);
    replace_checked(text, &patterns().bare_token, boundary, |_, end| Some((end, replacement.to_owned())))
}

/// `redactUrlCredentials(text, placeholder)`: mask URL userinfo and secret-bearing query values,
/// keeping the URL shape.
pub fn redact_url_credentials_with(text: &str, placeholder: &str) -> String {
    let patterns = patterns();
    let first = patterns
        .url_userinfo
        .replace_all(text, |captures: &regex::Captures<'_>| format!("{}{placeholder}@", &captures[1]));
    patterns
        .url_secret_query
        .replace_all(&first, |captures: &regex::Captures<'_>| format!("{}{placeholder}", &captures[1]))
        .into_owned()
}

/// `redactUrlCredentials(text)`.
pub fn redact_url_credentials(text: &str) -> String {
    redact_url_credentials_with(text, "***")
}

/// `redactText`: remove static credential shapes, URL credentials and registered runtime secrets.
pub fn redact_text(text: &str, options: &RedactOptions<'_>) -> String {
    if text.is_empty() {
        return String::new();
    }
    let patterns = patterns();
    let mask = regex::NoExpand(options.placeholder);
    let output = patterns.private_key.replace_all(text, mask.clone());
    let output = patterns.unterminated_private_key.replace_all(&output, mask);
    let output = if options.include_registered_secrets {
        redact_registered_secrets(&output, options.placeholder)
    } else {
        output.into_owned()
    };
    let output = redact_keyed_assignments(&output, options);
    let output = redact_authorization_schemes(&output, options);
    let output = replace_checked(
        &output,
        &patterns.google_oauth,
        |before, _| !is_alnum(before),
        |_, end| Some((end, options.placeholder.to_owned())),
    );
    let output = redact_bare_credential_tokens(&output, options.placeholder);
    if options.redact_urls {
        redact_url_credentials_with(&output, options.url_placeholder.unwrap_or(options.placeholder))
    } else {
        output
    }
}

/// `redactCredentialTokens`: every credential shape and registered secret, leaving URLs alone.
pub fn redact_credential_tokens(text: &str, placeholder: &str) -> String {
    redact_text(text, &RedactOptions { placeholder, redact_urls: false, ..RedactOptions::default() })
}

/// `redactCredentialText` (`main/services/diagnostics-contract.ts`): credentials in free text, and
/// nothing else, so plain URLs and paths stay.
pub fn redact_credential_text(text: &str, replacement: &str) -> String {
    redact_text(text, &RedactOptions { placeholder: replacement, ..RedactOptions::default() })
}

/// `redactModelText`: model-safe redaction for prompts and MCP instructions (keeps XML/JSON framing).
pub fn redact_model_text(text: &str) -> String {
    redact_text(text, &RedactOptions { preserve_auth_scheme: true, ..RedactOptions::default() })
}

/// The redaction of child-process diagnostics (`[redacted]`, scheme kept).
pub fn redact_diagnostic_text(text: &str) -> String {
    redact_text(
        text,
        &RedactOptions { placeholder: "[redacted]", preserve_auth_scheme: true, ..RedactOptions::default() },
    )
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

    // rust-only: the hand scanner replaces the value alternatives of KEYED_CREDENTIAL_ASSIGNMENT.
    #[test]
    fn keyed_values_end_where_the_js_pattern_ends() {
        for (input, expected) in [
            ("password: \"a \\\" b\" tail", "password: [x] tail"),
            ("password=\"open quote, tail", "password=[x] quote, tail"),
            ("Authorization: Bearer:, tail", "Authorization: [x], tail"),
            ("authorization: basic YWxpY2U6cHc=; tail", "authorization: [x]; tail"),
            ("cookie: ", "cookie: "),
            ("mytoken=abc123 x-token=abc123", "mytoken=abc123 x-token=abc123"),
            ("token=é漢字", "token=[x]"),
        ] {
            assert_eq!(redact_credential_tokens(input, "[x]"), expected, "{input}");
        }
    }
}

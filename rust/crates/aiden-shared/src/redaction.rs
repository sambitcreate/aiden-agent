//! One credential-redaction engine and one runtime secret registry
//! (`main/shared/redaction.ts` and `renderer/shared/credential-tokens.ts`) for text that leaves
//! its trust boundary: Bot error cards, model prompts, diagnostics, forked subagent context,
//! Git/GitHub errors and child-process stderr.
//!
//! What main hides is hidden here in main's order ([`crate::credential::floor`]): private-key blocks,
//! registered runtime secrets, keyed assignments, Authorization schemes, self-identifying vendor tokens, then
//! URL credentials. The rules of this app read the same text and hide more ([`crate::credential::extra`],
//! `.orch/ELECTRON-DEFECTS.md`): every spelling of a credential's name ([`crate::credential_names`]), a value
//! on a later line, PuTTY and PGP keys, the whole of a cookie or `Authorization` header, JSON inside a JSON
//! string, a URL password with `@` or `/` in it, signed-URL parameters, and more encodings of a registered
//! secret.
//!
//! Every scan is linear, so untrusted text can never make a redaction backtrack or read the same run twice.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use regex::Regex;

use crate::credential::extra::{Extra, Hidden, Masks, read_text};
use crate::credential::floor::{self, js_regex};
use crate::credential::marks::{Edit, Tracked};
use crate::credential::value::{MAX_ESCAPE_BYTES, MAX_ESCAPES, starts_word};
use crate::js::{is_js_whitespace, trim};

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
    /// Longest first, so one secret that contains another is removed whole. A literal with percent or
    /// `\u` escapes has a pattern beside it, because their hex digits may appear in either case.
    entries: Vec<(String, Option<Regex>)>,
}

impl SecretForms {
    /// Every form of every raw value that has at least `min_length` UTF-16 units.
    pub fn new<'a>(raw: impl IntoIterator<Item = &'a str>, min_length: usize) -> Self {
        let mut literals = BTreeSet::new();
        for value in raw.into_iter().filter(|value| !value.is_empty()) {
            literals.insert(value.to_owned());
            // A key file or certificate is often printed line by line.
            let lines = value.lines().filter(|_| value.contains('\n')).filter_map(registerable_secret);
            let lines: Vec<String> = lines.filter(|line| !line.starts_with("-----")).collect();
            for raw in lines.iter().map(String::as_str).chain([value]) {
                literals.extend(encoded_forms(raw).into_iter().filter(|form| utf16_len(form) >= min_length.max(1)));
            }
        }
        let mut literals: Vec<String> = literals.into_iter().collect();
        literals.sort_by(|a, b| utf16_len(b).cmp(&utf16_len(a)).then_with(|| a.cmp(b)));
        let entries = literals.into_iter().map(|literal| {
            let pattern = escaped_pattern(&literal);
            (literal, pattern)
        });
        Self { entries: entries.collect() }
    }

    pub fn redact(&self, text: &str, placeholder: &str) -> String {
        let mut tracked = Tracked::new(text);
        self.hide(&mut tracked, placeholder);
        tracked.text().to_owned()
    }

    /// Hide every form, one after the other.
    pub(crate) fn hide<'a>(&self, tracked: &mut Tracked<'a>, mask: &'a str) {
        for entry in &self.entries {
            let found = Self::places(entry, tracked.text());
            tracked.apply(found.into_iter().map(|range| Edit::new(range, mask)).collect());
        }
    }

    /// Every place of every form. They may overlap.
    pub(crate) fn ranges(&self, text: &str) -> impl Iterator<Item = Range<usize>> {
        self.entries.iter().flat_map(|entry| Self::places(entry, text))
    }

    /// Where a form stands in `text`. A pattern finds what its literal does.
    fn places((literal, pattern): &(String, Option<Regex>), text: &str) -> Vec<Range<usize>> {
        match pattern {
            Some(pattern) => pattern.find_iter(text).map(|found| found.range()).collect(),
            None => text.match_indices(literal.as_str()).map(|(at, found)| at..at + found.len()).collect(),
        }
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

/// How PHP, Python and Go write `json`: `/` as `\/`, only ASCII, and no HTML characters.
fn escape_json(json: &str, slash: bool, ascii: bool, html: bool) -> String {
    let mut out = String::with_capacity(json.len());
    for ch in json.chars() {
        if ch == '/' && slash {
            out.push_str("\\/");
        } else if (!ch.is_ascii() && ascii) || (matches!(ch, '<' | '>' | '&') && html) {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn encoded_forms(raw: &str) -> Vec<String> {
    let json = serde_json::to_string(raw).unwrap_or_default();
    let json = json.strip_prefix('"').and_then(|json| json.strip_suffix('"')).unwrap_or_default().to_owned();
    let base64 = BASE64.encode(raw.as_bytes());
    let base64url = base64.replace('+', "-").replace('/', "_").trim_end_matches('=').to_owned();
    let mut forms = vec![encode_uri_component(raw), encode_query_value(raw), base64, base64url];
    // `quote()` and `encodeURI`, which keep a slash.
    forms.extend([percent_encode(raw, b"-_.~/", false), percent_encode(raw, b"-_.!~*'();,/?:@&=+$#", false)]);
    for (slash, ascii, html) in
        [(true, false, false), (false, true, false), (true, true, false), (false, false, true), (true, true, true)]
    {
        forms.push(escape_json(&json, slash, ascii, html));
    }
    forms.push(json);
    forms
}

/// A pattern for `literal` whose percent and `\u` escapes match in either hex case; `None` without
/// escapes.
fn escaped_pattern(literal: &str) -> Option<Regex> {
    let mut source = String::new();
    let mut found = false;
    let mut rest = literal;
    while let Some(at) = rest.find(['%', '\\']) {
        source.push_str(&regex::escape(&rest[..at]));
        let (mark, digits) = if rest[at..].starts_with("\\u") { (2, 4) } else { (1, 2) };
        let hex =
            rest.get(at + mark..at + mark + digits).filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
        source.push_str(&regex::escape(&rest[at..at + mark]));
        rest = &rest[at + mark..];
        // `\n` and `\\` have no digits.
        if let Some(hex) = hex.filter(|_| mark == 2 || literal.as_bytes().contains(&b'%')) {
            found = true;
            source.push_str(&format!("(?i:{hex})"));
            rest = &rest[digits..];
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
    static LETTERS: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\p{L}+$"));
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

pub(crate) fn registered_forms() -> Option<Arc<SecretForms>> {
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
    /// The text was cut here: a string, an object, a URL or a token that is not finished at its end is
    /// masked to the end.
    pub cut: bool,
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
            cut: false,
        }
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')
}

/// The end of the run of `class` bytes at `from`, when it has at least `min` of them.
fn run_end(bytes: &[u8], from: usize, min: usize, class: impl Fn(u8) -> bool) -> Option<usize> {
    let length = bytes.get(from..)?.iter().take_while(|byte| class(**byte)).count();
    (length >= min).then_some(from + length)
}

/// Finds the shapes that need more than one run. It remembers the last run of word bytes at each
/// place in a token (its first, second and third part), so a text full of beginnings that share
/// their later parts (`eyJ-eyJ-….aaa…`) is still read once.
#[derive(Default)]
struct WordRuns {
    last: [std::ops::Range<usize>; 3],
}

impl WordRuns {
    fn end(&mut self, bytes: &[u8], from: usize, min: usize) -> Option<usize> {
        self.part_end(0, bytes, from, min)
    }

    /// The end of the word bytes at `from`, the `part`th part of a token.
    fn part_end(&mut self, part: usize, bytes: &[u8], from: usize, min: usize) -> Option<usize> {
        let last = &mut self.last[part];
        if !(last.start <= from && from < last.end) {
            *last = from..run_end(bytes, from, 0, is_word)?;
        }
        (last.end >= from + min).then_some(last.end)
    }

    /// The end of the self-identifying token that starts at `at`.
    fn token_end(&mut self, bytes: &[u8], at: usize) -> Option<usize> {
        self.vendor_token_end(bytes, at).or_else(|| {
            // A UUID, a colon and a secret.
            let id = bytes.get(at..at + 37).filter(|id| id[36] == b':')?;
            let shaped = id[..36].iter().enumerate().all(|(at, byte)| {
                if matches!(at, 8 | 13 | 18 | 23) { *byte == b'-' } else { byte.is_ascii_hexdigit() }
            });
            if shaped { self.end(bytes, at + 37, 16) } else { None }
        })
    }

    fn vendor_token_end(&mut self, bytes: &[u8], at: usize) -> Option<usize> {
        let rest = &bytes[at..];
        let after = |prefix: &str| rest.starts_with(prefix.as_bytes()).then_some(at + prefix.len());
        let any = |prefixes: &[&str]| prefixes.iter().find_map(|prefix| after(prefix));
        let alnum = |byte: u8| byte.is_ascii_alphanumeric();
        match rest.first()? {
            b'A' => {
                if let Some(from) = any(&["AKIA", "ASIA"]) {
                    let id = bytes.get(from..from + 16)?;
                    let whole = id.iter().all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
                        && !bytes.get(from + 16).copied().is_some_and(alnum);
                    return whole.then_some(from + 16);
                }
                self.end(bytes, after("AIza")?, 20)
            }
            b'S' => {
                let dot = self.end(bytes, after("SG.")?, 12).filter(|end| bytes.get(*end) == Some(&b'.'))?;
                self.part_end(1, bytes, dot + 1, 12)
            }
            b'e' if rest.starts_with(b"eyJ") => {
                let first = self.end(bytes, at + 3, 10).filter(|end| bytes.get(*end) == Some(&b'.'))?;
                let second = self.part_end(1, bytes, first + 1, 10).filter(|end| bytes.get(*end) == Some(&b'.'))?;
                self.part_end(2, bytes, second + 1, 10)
            }
            b'g' => {
                if let Some(from) = any(&["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]) {
                    return run_end(bytes, from, 16, alnum);
                }
                if let Some(from) = after("github_pat_") {
                    return run_end(bytes, from, 16, |byte| alnum(byte) || byte == b'_');
                }
                if let Some(from) = after("glpat-") {
                    return self.end(bytes, from, 10);
                }
                self.end(bytes, after("gsk_")?, 16)
            }
            b'h' => run_end(bytes, after("hf_")?, 10, alnum),
            b'n' => match after("npm_") {
                Some(from) => run_end(bytes, from, 10, alnum),
                None => self.end(bytes, after("nvapi-")?, 16),
            },
            b'p' => match after("pypi-") {
                Some(from) => self.end(bytes, from, 10),
                None => self.end(bytes, after("pplx-")?, 16),
            },
            b's' | b'r' => {
                if let Some(from) = after("sk-") {
                    return self.end(bytes, from, 8);
                }
                if let Some(from) = after("r8_") {
                    return self.end(bytes, from, 16);
                }
                run_end(bytes, any(&["sk_live_", "sk_test_", "rk_live_", "rk_test_"])?, 12, alnum)
            }
            b'x' => {
                let from = any(&["xoxb-", "xoxa-", "xoxp-", "xoxr-", "xoxs-"])?;
                run_end(bytes, from, 8, |byte| alnum(byte) || byte == b'-')
            }
            b'y' => self.end(bytes, after("ya29.")?, 10),
            b'c' => self.end(bytes, after("csk-")?, 16),
            b't' => self.end(bytes, any(&["tskey-auth-", "tskey-api-"])?, 16),
            _ => None,
        }
    }
}

/// `ya29.…` access tokens and `1//…` refresh tokens.
pub(crate) fn google_oauth_end(bytes: &[u8], at: usize) -> Option<usize> {
    let class = |byte: u8| is_word(byte) || byte == b'.';
    if bytes[at..].starts_with(b"ya29.") {
        return run_end(bytes, at + 5, 4, class);
    }
    bytes[at..].starts_with(b"1//").then(|| run_end(bytes, at + 3, 20, class)).flatten()
}

/// Finds the ends of self-identifying credential shapes in one text (`BARE_CREDENTIAL_TOKEN`).
pub(crate) fn bare_token_end() -> impl FnMut(&[u8], usize) -> Option<usize> {
    let mut runs = WordRuns::default();
    move |bytes, at| runs.token_end(bytes, at)
}

/// `redactBareCredentialTokens`: self-identifying credential shapes.
pub fn redact_bare_credential_tokens(text: &str, replacement: &str) -> String {
    let mut tracked = Tracked::new(text);
    floor::bare_tokens(&mut tracked, replacement);
    tracked.text().to_owned()
}

/// The tokens that main shows: behind an escaped character (`\nghp_…` in a JSON string), a `Bearer 12|…` of
/// Laravel, and what a cut left at the end of the text.
pub(crate) fn extra_tokens(text: &str, cut: bool, extra: &mut Vec<Extra>) {
    let bytes = text.as_bytes();
    // Helper text shows the tokens of Google's OAuth in main.
    for start in ["ya29.", "1//"] {
        let mut end = 0usize;
        for (at, _) in text.match_indices(start).filter(|(at, _)| starts_word(bytes, *at)) {
            if at >= end {
                let token = google_oauth_end(bytes, at);
                extra.extend(token.map(|token| (at..token, Hidden::Token)));
                end = token.unwrap_or(at);
            }
        }
    }
    let mut token_end = bare_token_end();
    let mut end = 0usize;
    if text.contains(['\\', '%']) {
        for (mark, _) in text.match_indices(['\\', '%']) {
            for at in mark + 2..=(mark + MAX_ESCAPE_BYTES).min(bytes.len().saturating_sub(1)) {
                let open = at >= end && bytes[at].is_ascii_alphanumeric() && bytes[at - 1].is_ascii_alphanumeric();
                let token = open.then(|| token_end(bytes, at).or_else(|| google_oauth_end(bytes, at))).flatten();
                if let Some(token) = token.filter(|_| starts_word(bytes, at)) {
                    extra.push((at..token, Hidden::Token));
                    end = token;
                }
            }
        }
    }
    static BEARER: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(r"(?i)\b(?:n|r)?(?:Bearer|Basic)[ \t]+([A-Za-z0-9._~+/=-]+(?:\|[A-Za-z0-9._~+/=-]+)*)")
    });
    if text.contains(['|', '\\']) {
        for found in BEARER.captures_iter(text) {
            let (Some(whole), Some(value)) = (found.get(0), found.get(1)) else { break };
            let escaped = text[..whole.start()].ends_with('\\');
            if value.len() >= 8 && (value.as_str().contains('|') || escaped) {
                extra.push((value.range(), Hidden::Value));
            }
        }
    }
    if cut {
        extra.extend(cut_token(text).map(|start| (start..text.len(), Hidden::Token)));
    }
}

/// Where the last word of a text starts.
fn last_word(text: &str, marks: &[char]) -> usize {
    let mark = text.rfind(|ch: char| is_js_whitespace(ch) || marks.contains(&ch));
    mark.map_or(0, |at| at + text[at..].chars().next().map_or(1, char::len_utf8))
}

/// The start of a token that a cut at the end of `text` made too short for the other rules.
fn cut_token(text: &str) -> Option<usize> {
    let start = last_word(text, &['"', '\'', '`', '<', '>', ',', ';']);
    let word = &text[start..];
    // The rest of a token would have made it long enough.
    let whole = format!("{word}{}", "a".repeat(32));
    let mut token_end = bare_token_end();
    let at = (0..word.len()).find(|at| {
        let (bytes, at) = (whole.as_bytes(), *at);
        let open = bytes[at].is_ascii_alphanumeric() && starts_word(bytes, at);
        // `sk` alone is a word, `sk-` is the start of a key.
        open && token_end(bytes, at).or_else(|| google_oauth_end(bytes, at)).is_some_and(|end| end > word.len())
            && word[at..].contains(['-', '_', '.', '/', 'A'])
    });
    at.map(|at| start + at)
}

/// Whether `user:password` stands in the place of a host, whose `@` has not come yet. A port is a number.
fn holds_open_password(host: &str) -> bool {
    host.split_once(':').is_some_and(|(_, rest)| {
        let port = rest.split('/').next().unwrap_or_default();
        !host.starts_with('[') && (port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

/// Whether a host stands at `at`, behind the `@` of an address, and a path behind it. When the text in front of
/// the `@` holds a password, that may go on (`ss/w0rd@`), so a host needs more than one label there.
fn starts_host(text: &str, at: usize, password: bool) -> bool {
    let rest = &text[at..text.floor_char_boundary(at + 256)];
    let end = rest.find(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-'))).unwrap_or(rest.len());
    let (host, behind) = rest.split_at(end);
    let port = behind.strip_prefix(':').unwrap_or_default();
    let digits = port.bytes().take_while(u8::is_ascii_digit).count();
    let has_port = (2..=5).contains(&digits) && port[digits..].starts_with('/');
    let labels = host.split('.').count();
    let number = labels == 4 && host.split('.').all(|part| part.parse::<u8>().is_ok());
    let last = host.rsplit('.').next().unwrap_or_default();
    let name = labels > 1 && last.len() >= 2 && last.bytes().all(|byte| byte.is_ascii_alphabetic());
    behind.starts_with(['/', ':'])
        && !host.split('.').any(str::is_empty)
        && (!password || number || name || host == "localhost" || has_port)
}

/// What stands before the host of an address and what signs it, where main shows it. The password may hold `@`
/// and `/`, so it runs to the first `@` with a host and its path behind it (`git@github.com/a/b.git@v1`), or
/// else to the last one before white space, a quote, `<`, `>`, `?` or `#`. A `cut` text, or a line that is
/// still arriving (`live`), may end in a password.
pub(crate) fn extra_addresses(text: &str, cut: bool, live: bool, extra: &mut Vec<Extra>) {
    static SIGNED: LazyLock<Regex> = LazyLock::new(|| {
        js_regex(concat!(
            r"(?i)[?&](?:sig|signature|x-amz-(?:credential|security-token|signature)",
            r#"|x-goog-(?:credential|signature))=([^&\s"'<>]+)"#,
        ))
    });
    if text.contains('=') {
        let values = SIGNED.captures_iter(text).filter_map(|found| found.get(1));
        extra.extend(values.map(|value| (value.range(), Hidden::Address)));
    }
    /// The most `@` of one address that are asked for a host. Hostile text has any number of them.
    const MAX_HOSTS: usize = 8;
    let bytes = text.as_bytes();
    let mut search = 0usize;
    // Where the current URL's text ends, and every `@` in it.
    let (mut span_end, mut ats) = (0usize, Vec::new());
    while let Some(found) = text[search..].find(':') {
        let colon = search + found;
        let from = search;
        search = colon + 1;
        let Some(start) = authority_start(bytes, search) else { continue };
        search = start;
        let scheme = bytes[from..colon]
            .iter()
            .rev()
            .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-'))
            .count();
        let scheme = &text[colon - scheme..colon];
        if !scheme.bytes().any(|byte| byte.is_ascii_alphabetic()) {
            continue;
        }
        let web = ["http", "https", "ws", "wss"].iter().any(|name| scheme.eq_ignore_ascii_case(name));
        if start > span_end {
            span_end = start;
            ats.clear();
            for (offset, ch) in text[start..].char_indices() {
                if is_js_whitespace(ch) || matches!(ch, '"' | '\'' | '`' | '<' | '>' | '?' | '#') {
                    break;
                }
                // `https://a:b@h/x,https://…`: the next URL has its own.
                if matches!(ch, ',' | ';' | '|') && starts_url(bytes, start + offset + 1) {
                    break;
                }
                span_end = start + offset + ch.len_utf8();
                if ch == '@' {
                    ats.push(start + offset);
                }
            }
        }
        let authority = text[start..]
            .char_indices()
            .find(|(_, ch)| matches!(ch, '/' | '@') || is_js_whitespace(*ch))
            .map(|(offset, ch)| (start + offset, ch));
        // The `@` in front of the host. `from` is the first one that may be it.
        let host_at = |from: usize| {
            let password = text[start..from].contains(':');
            let first = ats.partition_point(|at| *at < from);
            let hosts = ats[first..].iter().take(MAX_HOSTS).find(|at| starts_host(text, **at + 1, password));
            hosts.or(ats.last()).copied().filter(|at| *at >= from)
        };
        let end = match authority {
            Some((at, '@')) if at > start => Some(host_at(at).unwrap_or(at)),
            // `user:pa/ss@host`: what follows the colon is not a port. Only a web address has a
            // path with an `@` in it, such as a package's.
            Some((at, '/')) if at > start => {
                let port = text[start..at].trim_end_matches('\\').rsplit_once(':').map(|(_, port)| port);
                let is_port = port.is_none_or(|port| web && port.bytes().all(|byte| byte.is_ascii_digit()));
                if is_port || bytes[start] == b'[' { None } else { host_at(at) }
            }
            _ => None,
        };
        if let Some(end) = end {
            extra.push((start..end, Hidden::Address));
            search = end;
        }
    }
    if cut || live {
        let marks: &[char] = if live { &['"', '\'', '`', '<', '>'] } else { &['"', '\'', '`', '<', '>', ',', ';'] };
        let word = last_word(text, marks);
        let Some(start) = text[word..].rfind("://").map(|at| word + at + 3) else { return };
        let host = text[start..].split(['?', '#']).next().unwrap_or_default();
        // `https://q7Zp0xW3…@host` before its `@`: no host has a word like that.
        let token = cut
            && host.len() >= 16
            && !host.contains(['.', '/', ':', '-'])
            && host.bytes().any(|byte| byte.is_ascii_digit());
        if !host.contains('@') && !host.starts_with(['[', '*']) && (holds_open_password(host) || token) {
            extra.push((start..text.len(), Hidden::Address));
        }
    }
}

/// Where an address goes on behind the colon of its scheme: after `//`, or `\/\/` as PHP writes it in JSON.
fn authority_start(bytes: &[u8], mut at: usize) -> Option<usize> {
    for _ in 0..2 {
        at += bytes[at..].iter().take(MAX_ESCAPES).take_while(|byte| **byte == b'\\').count();
        if bytes.get(at) != Some(&b'/') {
            return None;
        }
        at += 1;
    }
    Some(at)
}

/// Whether a scheme and `://` stand at `at`.
fn starts_url(bytes: &[u8], at: usize) -> bool {
    let scheme = bytes[at..].iter().take(24).take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'+').count();
    scheme > 0 && bytes[at + scheme..].starts_with(b"://")
}

/// `redactUrlCredentials(text, placeholder)`: mask URL userinfo and secret-bearing query values,
/// keeping the URL shape.
pub fn redact_url_credentials_with(text: &str, placeholder: &str) -> String {
    let mut tracked = Tracked::new(text);
    floor::url_credentials(&mut tracked, placeholder);
    let mut extra = Vec::new();
    extra_addresses(text, false, false, &mut extra);
    tracked.finish(extra, Masks::all(placeholder), false)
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
    redact_read_text(text, read_text(text, options.cut), options)
}

/// [`redact_text`] with what the rules of this app found in the text.
pub(crate) fn redact_read_text(text: &str, mut extra: Vec<Extra>, options: &RedactOptions<'_>) -> String {
    let registered = registered_forms().filter(|_| options.include_registered_secrets);
    if let Some(forms) = &registered {
        extra.extend(forms.ranges(text).map(|range| (range, Hidden::Key)));
    }
    if !options.redact_urls {
        extra.retain(|(_, hidden)| *hidden != Hidden::Address);
    }
    let mut tracked = Tracked::new(text);
    floor::redact_text(&mut tracked, options, registered.as_deref());
    let masks = Masks {
        value: options.assignment_placeholder.unwrap_or(options.placeholder),
        address: options.url_placeholder.unwrap_or(options.placeholder),
        ..Masks::all(options.placeholder)
    };
    tracked.finish(extra, masks, false)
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
    redact_text(text, &DIAGNOSTIC)
}

/// [`redact_diagnostic_text`] for text that was cut at its end: what the cut left of a credential is
/// still one. In whole text an open quote or half a URL is a coincidence.
pub fn redact_cut_diagnostic_text(text: &str) -> String {
    redact_diagnostic_record(text, read_text(text, true), true)
}

/// A record of diagnostics with what the rules of this app found in its lines.
pub(crate) fn redact_diagnostic_record(text: &str, extra: Vec<Extra>, cut: bool) -> String {
    let shown = redact_read_text(text, extra, &RedactOptions { cut, ..DIAGNOSTIC });
    if cut { redact_cut_secret(&shown, DIAGNOSTIC.placeholder) } else { shown }
}

const DIAGNOSTIC_PLACEHOLDER: &str = "[redacted]";
const DIAGNOSTIC: RedactOptions<'static> = RedactOptions {
    placeholder: DIAGNOSTIC_PLACEHOLDER,
    assignment_placeholder: None,
    authorization_placeholder: None,
    preserve_auth_scheme: true,
    url_placeholder: None,
    redact_urls: true,
    include_registered_secrets: true,
    cut: false,
};

/// What Git or GitHub printed, for a person to read. Main masks URL credentials only; a token or
/// registered secret that a hook or a remote printed gets the same `***`.
pub fn redact_command_failure(text: &str) -> String {
    redact_text(text, &RedactOptions { placeholder: "***", preserve_auth_scheme: true, ..RedactOptions::default() })
}

/// Text of an error that another program wrote: at most `max_bytes` of it, redacted before
/// anything shortens it, with what the cut left of a credential masked too.
pub fn redact_untrusted_error(text: &str, max_bytes: usize) -> String {
    let kept = &text[..text.floor_char_boundary(max_bytes)];
    if kept.len() == text.len() { redact_diagnostic_text(kept) } else { redact_cut_diagnostic_text(kept) }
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
            ("mytoken=abc123", "mytoken=abc123"),
            ("token=é漢字", "token=[x]"),
        ] {
            assert_eq!(redact_credential_tokens(input, "[x]"), expected, "{input}");
        }
    }

    fn masked(input: &str) -> String {
        redact_text(input, &RedactOptions { placeholder: "[x]", ..RedactOptions::default() })
    }

    // rust-only: main refuses a credential name after `_` or `-` (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_prefix_does_not_hide_a_credential_name() {
        for (input, expected) in [
            ("DB_PASSWORD=hunter2hunter", "DB_PASSWORD=[x]"),
            ("ACME_API_KEY=q7Zp0xW3vN8mT2 next", "ACME_API_KEY=[x] next"),
            ("STRIPE_WEBHOOK_SECRET=q7Zp0xW3", "STRIPE_WEBHOOK_SECRET=[x]"),
            ("X-Api-Key: q7Zp0xW3vN8mT2", "X-Api-Key: [x]"),
            ("run --token=q7Zp0xW3 --verbose", "run --token=[x] --verbose"),
            ("session_token=q7Zp x_auth_token: q7Zp", "session_token=[x] x_auth_token: [x]"),
            (
                "SSH_PRIVATE_KEY=abc passphrase: d3f4 session-key=g5h6",
                "SSH_PRIVATE_KEY=[x] passphrase: [x] session-key=[x]",
            ),
        ] {
            assert_eq!(masked(input), expected, "{input}");
        }
        for readable in [
            "max_tokens=4096",
            "\"max_tokens\": 4096",
            "input_tokens: 12, output_tokens: 9",
            "token_count=3",
            "tokens: 5",
        ] {
            assert_eq!(masked(readable), readable);
        }
    }

    // rust-only: main masks the first cookie and the scheme word only (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_header_with_several_words_is_masked_whole() {
        for (input, expected) in [
            ("Cookie: theme=dark; session=q7Zp0x\nHost: a", "Cookie: [x]\nHost: a"),
            ("Set-Cookie: sid=q7Zp0x; Path=/; HttpOnly", "Set-Cookie: [x]"),
            ("cookie: [x]; session=q7Zp0x", "cookie: [x]"),
            ("Authorization: Token q7Zp0xW3\nHost: a", "Authorization: [x]\nHost: a"),
            ("Proxy-Authorization: ApiKey q7Zp0xW3", "Proxy-Authorization: [x]"),
            ("Authorization: Digest username=\"bob\", response=\"q7Zp\"\nok", "Authorization: [x]\nok"),
            ("Authorization: AWS4-HMAC-SHA256 Credential=AK/2026, Signature=q7Zp", "Authorization: [x]"),
            (
                "curl -H 'Authorization: Token q7Zp0xW3' https://a.example/",
                "curl -H 'Authorization: [x]' https://a.example/",
            ),
            (r#"{"log":"Cookie: a=1; b=q7Zp","status":401}"#, r#"{"log":"Cookie: [x]","status":401}"#),
            (r#"{"m":"{\"h\":\"Cookie: a=1; b=q7Zp\"}"}"#, r#"{"m":"{\"h\":\"Cookie: [x]\"}"}"#),
            ("authorization=Token q7Zp0xW3 status=401", "authorization=[x] status=401"),
            ("cookie=a=1; b=q7Zp status=401", "cookie=[x] status=401"),
            ("Authorization: Bearer q7Zp0xW3 was refused", "Authorization: [x] was refused"),
        ] {
            assert_eq!(masked(input), expected, "{input}");
        }
        assert_eq!(redact_model_text("Authorization: Token q7Zp0xW3"), "Authorization: [REDACTED]");
    }

    // rust-only: main masks the first word of such a sentence; the rest must stay.
    #[test]
    fn a_sentence_about_a_header_stays_readable() {
        for (input, expected) in [
            (
                "- Payment authorization: never pay more than 50 EUR without asking first.",
                "- Payment authorization: [x] pay more than 50 EUR without asking first.",
            ),
            (
                "Authorization: always ask the person before you pay anything.",
                "Authorization: [x] ask the person before you pay anything.",
            ),
            (
                "Cookie: accept only the necessary ones, then continue to the page.",
                "Cookie: [x] only the necessary ones, then continue to the page.",
            ),
            ("Baking cookie: 200 g flour, 100 g butter", "Baking cookie: [x] g flour, 100 g butter"),
            // A scheme nobody listed still hides its credentials.
            ("Authorization: Custom q7Zp0xW3vN8", "Authorization: [x]"),
            ("Authorization: Custom id=\"bob\", mac=\"q7Zp\"", "Authorization: [x]"),
        ] {
            assert_eq!(masked(input), expected, "{input}");
        }
    }

    // rust-only: main knows a list of spellings (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn every_spelling_of_a_credential_name_hides_its_value() {
        let secret = "q7Zp0xW3vN8mT2";
        for name in [
            "botToken",
            "dbPassword",
            "PGPASSWORD",
            "DB_PASS",
            "SMTP_PASS",
            "OPENAI_KEY",
            "stripeSecretKey",
            "SECRET_KEY_BASE",
            "SecretAccessKey",
            "secret_access_key",
            "AWS_ACCESS_KEY",
            "PASSWORD_PROD",
            "API_KEY_2",
            "slackToken",
            "webhookSecret",
            "linearApiKey",
            "accessKey",
        ] {
            for text in [
                format!("{name}={secret} ok"),
                format!("{name} = '{secret}' ok"),
                format!("{name}: {secret}, ok"),
                format!("{{\"{name}\": \"{secret}\", \"a\": \"ok\"}}"),
                format!("{{\"b\":\"{{\\\"{name}\\\":\\\"{secret}\\\"}}\",\"a\":\"ok\"}}"),
                format!("{name}:\n  {secret}\nok"),
                format!("{name}: |\n  {secret}\n  {secret}\nok"),
                format!("{{:{name}=>\"{secret}\"}} ok"),
                format!("'{name}' => '{secret}', ok"),
                format!("{name} := \"{secret}\" ok"),
            ] {
                for shown in [masked(&text), crate::credential_text::sanitize_credential_text(&text)] {
                    assert!(!shown.contains(secret), "{text}: {shown}");
                }
                assert!(masked(&text).contains("ok"), "{text}: {}", masked(&text));
            }
        }
        assert_eq!(masked("psql --password q7Zp0xW3 -h db"), "psql --password [x] -h db");
        // Main's own rule takes the second `=` for the value (`main/shared/redaction.ts:20`).
        assert_eq!(masked("password == \"q7Zp0xW3\""), "password =[x] [x]");
        assert_eq!(masked("user=bob pass=q7Zp0xW3"), "user=bob pass=[x]");
        for readable in [
            "max_tokens=4096 maxTokens: 4096 tokenCount=3 tokens: 5",
            "next_page_token=CAUQAA nextPageToken: \"CAUQAA\"",
            "PATH=/usr/bin:/bin primaryKey: id CACHE_KEY=linux-v2",
            "sha256: 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "tokens.map(token => token.id); BotToken::new(id); render_pass: 2 pass=12 fail=0",
            "use --token to sign in, or --max-tokens 10",
            "/Users/bob/keys/api_key.txt",
        ] {
            assert_eq!(masked(readable), readable);
            // Main hides more in helper text, and this app nothing beyond that.
            let mut main = Tracked::new(readable);
            floor::sanitize_credential_text(&mut main);
            assert_eq!(crate::credential_text::sanitize_credential_text(readable), main.text());
        }
    }

    // rust-only: main's shared redactor has none of these (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_credential_on_several_lines_is_masked_whole() {
        for (input, expected) in [
            ("db:\n  password: |\n    q7Zp\n    0xW3\nhost: a", "db:\n  password: [x]\nhost: a"),
            ("password: >-\n  q7Zp0xW3\nhost: a", "password: [x]\nhost: a"),
            ("PuTTY-User-Key-File-2: ssh-rsa\nPrivate-Lines: 1\nq7Zp\nPrivate-MAC: 12ab\nhost: a", "[x]\nhost: a"),
            // The first file has no line end: the second one begins behind its last number.
            (
                "PuTTY-User-Key-File-2: ssh-rsa\nPrivate-MAC: 12abPuTTY-User-Key-File-3: ssh-rsa\nq7Zp\nPrivate-MAC: 1\nhost: a",
                "[x]\nhost: a",
            ),
            (
                "-----BEGIN PGP PRIVATE KEY BLOCK-----\n\nq7Zp\n-----END PGP PRIVATE KEY BLOCK-----\nhost: a",
                "[x]\nhost: a",
            ),
            ("-----BEGIN PGP PRIVATE KEY BLOCK-----\nq7Zp", "[x]"),
        ] {
            assert_eq!(masked(input), expected, "{input}");
        }
    }

    // rust-only: main registers fewer forms (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_registered_secret_is_masked_in_the_forms_that_programs_print() {
        let forms = SecretForms::new(["q7Zp/0x&W3<v>N8+é"], 8);
        for printed in [
            "q7Zp\\/0x&W3<v>N8+é",
            "q7Zp/0x\\u0026W3\\u003cv\\u003eN8+é",
            "q7Zp/0x\\u0026W3\\u003Cv\\u003EN8+é",
            "q7Zp/0x&W3<v>N8+\\u00e9",
            "q7Zp\\/0x&W3<v>N8+\\u00E9",
            "q7Zp/0x%26W3%3Cv%3EN8%2B%C3%A9",
            "q7Zp/0x&W3%3cv%3eN8+%c3%a9",
        ] {
            assert_eq!(forms.redact(printed, "[x]"), "[x]", "{printed}");
        }
        let forms = SecretForms::new(["-----BEGIN KEY-----\nfirst-line-77\r\nq7Zp0xW3vN8\nshort\n"], 8);
        assert_eq!(forms.redact("a first-line-77 b", "[x]"), "a [x] b");
        assert_eq!(forms.redact("q7Zp0xW3vN8", "[x]"), "[x]");
        assert_eq!(forms.redact("-----BEGIN KEY----- short", "[x]"), "-----BEGIN KEY----- short");
    }

    // rust-only: main reads a plain quote after the name only (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_credential_in_json_inside_a_json_string_is_masked() {
        let secret = "q7Zp0 xW3\"vN8";
        let mut body = serde_json::json!({ "password": secret, "user": "bob" }).to_string();
        for level in 0..3 {
            let shown = masked(&body);
            assert!(!shown.contains("q7Zp0") && !shown.contains("vN8"), "level {level}: {shown}");
            assert!(shown.contains("bob"), "level {level}: {shown}");
            body = serde_json::json!({ "body": body }).to_string();
        }
        assert_eq!(masked(r#"{"b":"{\"token\":\"open"}"#), r#"{"b":"{\"token\":[x]"}"#);
    }

    // rust-only: main stops at the first `@` or `/` (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_url_password_with_reserved_characters_is_masked_whole() {
        for (input, expected) in [
            ("https://app:p@ssw0rd@db/x", "https://***@db/x"),
            ("postgres://app:p@ss/w0rd@db:5432/x", "postgres://***@db:5432/x"),
            ("postgres://app:pa/ss@db:5432/x", "postgres://***@db:5432/x"),
            ("postgres://app:12/34pw@db/x", "postgres://***@db/x"),
            (
                "see https://unpkg.com/@scope/pkg@1.2 and https://h:8080/@a",
                "see https://unpkg.com/@scope/pkg@1.2 and https://h:8080/@a",
            ),
            ("(https://a:b@h/x) \"https://c:d@h/y\" me@h", "(https://***@h/x) \"https://***@h/y\" me@h"),
            ("https://b/o?sv=1&sig=q7Zp0x", "https://b/o?sv=1&sig=***"),
            (
                "https://s3/x?X-Amz-Credential=AK&X-Amz-Signature=q7Zp&X-Amz-Security-Token=t&page=2",
                "https://s3/x?X-Amz-Credential=***&X-Amz-Signature=***&X-Amz-Security-Token=***&page=2",
            ),
            ("https://g/x?X-Goog-Signature=q7Zp", "https://g/x?X-Goog-Signature=***"),
            ("http://[::1]:80/a@b", "http://[::1]:80/a@b"),
        ] {
            assert_eq!(redact_url_credentials(input), expected, "{input}");
        }
    }

    // rust-only: every vendor shape, against the letters around it.
    #[test]
    fn a_token_needs_a_left_boundary_and_its_full_length() {
        let id = "0123abcd-0123-0123-0123-0123456789ab";
        for token in [
            "AKIAABCDEFGHIJKLMNOP".to_owned(),
            "SG.abcdefghijkl.abcdefghijkl".to_owned(),
            "csk-abcdefghijklmnop".to_owned(),
            "tskey-auth-abcdefghijklmnop".to_owned(),
            "rk_live_abcdefghijkl".to_owned(),
            "nvapi-abcdefghijklmnop".to_owned(),
            format!("{id}:abcdefghijklmnop"),
            format!("{}:abcdefghijklmnop", id.to_uppercase()),
        ] {
            assert_eq!(redact_bare_credential_tokens(&format!("é{token}. _{token}"), "[x]"), "é[x]. _[x]", "{token}");
            let inside = format!("x{token}");
            assert_eq!(redact_bare_credential_tokens(&inside, "[x]"), inside);
        }
        for short in ["AKIAABCDEFGHIJKLMNOPQ", "SG.abcdefghijkl.abc", "eyJabcdefghijkl.abc", "csk-abc"] {
            assert_eq!(redact_bare_credential_tokens(short, "[x]"), short);
        }
    }
}

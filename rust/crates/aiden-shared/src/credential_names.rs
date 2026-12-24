//! Which names own a credential: one rule for every redactor, for JSON fields and for connector
//! settings.
//!
//! A name is read word by word (`linearAPIKey` and `LINEAR_API_KEY` are both `linear api key`), so
//! no prefix, suffix or spelling hides it, and `maxTokens` or `next_page_token` stay readable. Main
//! has a list of spellings instead (`.orch/ELECTRON-DEFECTS.md`).

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// `nameSegments`: the lower-case words of a name, split at punctuation and case changes.
pub fn name_words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (index, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            words.push(String::new());
            continue;
        }
        let previous = index.checked_sub(1).map(|at| chars[at]);
        let word_starts = ch.is_ascii_uppercase()
            && previous.is_some_and(|previous| {
                previous.is_ascii_lowercase()
                    || previous.is_ascii_digit()
                    || (previous.is_ascii_uppercase() && chars.get(index + 1).is_some_and(char::is_ascii_lowercase))
            });
        if word_starts {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut() {
            word.push(ch.to_ascii_lowercase());
        }
    }
    words.retain(|word| !word.is_empty());
    words
}

/// Words after a credential's name that do not change what it is (`SECRET_KEY_BASE`, `API_KEY_2`).
const SUFFIXES: &[&str] = &[
    "backup",
    "base",
    "current",
    "dev",
    "development",
    "live",
    "new",
    "old",
    "previous",
    "primary",
    "prod",
    "production",
    "secondary",
    "staging",
    "test",
];
/// One word that is a credential, also at the end of a longer lower-case word (`dbpassword`).
const WORD_ENDINGS: &[&str] = &[
    "accesskey",
    "accesstoken",
    "apikey",
    "authtoken",
    "clientsecret",
    "passphrase",
    "passwd",
    "password",
    "privatekey",
    "refreshtoken",
    "secretkey",
];
const WORDS: &[&str] = &["authorization", "cookie", "credential", "credentials", "pgpass", "pwd", "secret", "token"];
/// What makes a `key` a credential. A database, cache or message key is not one.
const KEY_KINDS: &[&str] = &[
    "access",
    "admin",
    "anthropic",
    "api",
    "auth",
    "azure",
    "encryption",
    "gemini",
    "github",
    "hmac",
    "jwt",
    "license",
    "linear",
    "master",
    "openai",
    "openrouter",
    "private",
    "secret",
    "service",
    "session",
    "signing",
    "stripe",
    "webhook",
];
/// `CACHE_KEY` and the like, the only environment names in `_KEY` that are not a credential.
const ORDINARY_KEYS: &[&str] = &[
    "cache",
    "column",
    "composite",
    "event",
    "field",
    "foreign",
    "group",
    "hash",
    "host",
    "idempotency",
    "index",
    "lookup",
    "map",
    "message",
    "object",
    "partition",
    "primary",
    "public",
    "registry",
    "row",
    "sort",
    "storage",
    "translation",
    "unique",
];
/// What makes a `pass` a password: `render_pass` is not one.
const PASS_KINDS: &[&str] = &[
    "admin", "auth", "basic", "database", "db", "email", "ftp", "http", "imap", "login", "mail", "mongo", "mysql",
    "postgres", "proxy", "redis", "registry", "root", "smtp", "ssh", "user",
];

/// The words of a name without its suffixes, and whether it is written like an environment name.
fn credential_words(name: &str) -> (Vec<String>, bool) {
    let mut words = name_words(name);
    if let Some(last) = words.last_mut() {
        last.truncate(last.trim_end_matches(|ch: char| ch.is_ascii_digit()).len());
    }
    words.retain(|word| !word.is_empty());
    while words.len() > 1 && words.last().is_some_and(|last| SUFFIXES.contains(&last.as_str())) {
        words.pop();
    }
    (words, name.contains('_') && !name.bytes().any(|byte| byte.is_ascii_lowercase()))
}

/// Whether a name (`botToken`, `X-Api-Key`, `db password`) owns a credential.
pub fn is_credential_name(name: &str) -> bool {
    let (words, environment) = credential_words(name);
    let Some((last, before)) = words.split_last() else { return false };
    let kind = before.last().map(String::as_str);
    let is = |list: &[&str]| kind.is_some_and(|kind| list.contains(&kind));
    match last.as_str() {
        "token" => !is_ordinary_token(kind),
        "key" => is(KEY_KINDS) || (environment && kind.is_some() && !is(ORDINARY_KEYS)),
        "pass" => is(PASS_KINDS) || (environment && kind.is_some()),
        "string" => is(&["connection"]),
        "url" => is(&["database", "db"]),
        "id" => is(&["session"]) || words.ends_with(&["access".into(), "key".into(), "id".into()]),
        last => WORDS.contains(&last) || WORD_ENDINGS.iter().any(|ending| last.ends_with(ending)),
    }
}

/// `next_page_token`: a place in a list, which a reader needs.
fn is_ordinary_token(kind: Option<&str>) -> bool {
    kind.is_some_and(|kind| ["continuation", "next", "page"].contains(&kind))
}

/// Whether the name that ends at `end` is one a reader needs, although it ends in `token`.
pub(crate) fn names_ordinary_token(text: &str, end: usize) -> bool {
    // A name is short: a longer run is hostile text, which must not be read again and again.
    let start = text.as_bytes()[..end]
        .iter()
        .rev()
        .take(64)
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        .count();
    let words = name_words(&text[end - start..end]);
    words
        .split_last()
        .is_some_and(|(last, before)| last == "token" && is_ordinary_token(before.last().map(String::as_str)))
}

/// `name = value` in text.
pub(crate) struct Assignment {
    pub name: Range<usize>,
    /// Where the value starts.
    pub value: usize,
}

/// The next assignment at or after `from` whose name owns a credential. A refused one is stepped
/// over whole, so no text is read twice.
pub(crate) fn next_credential_assignment(text: &str, from: usize) -> Option<Assignment> {
    static ASSIGNMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"([A-Za-z][A-Za-z0-9]*(?:[_.-]+[A-Za-z0-9]+)*)",
            r#"((?:\\*["'`])?(?:\*{1,2}|_{1,2}|~~)?\s*(?::=|=>|:|={1,3})\s*)"#,
        ))
        .ok()
    });
    let mut search = from;
    while let Some(found) = ASSIGNMENT.as_ref()?.captures_at(text, search) {
        let (whole, name, separator) = (found.get(0)?, found.get(1)?, found.get(2)?);
        search = whole.end();
        let value = &text[search..];
        // A few characters are enough to tell a number, and the value may be hostile text.
        let first: String =
            value.chars().take(32).take_while(|ch| !ch.is_whitespace() && !matches!(ch, ',' | ';')).collect();
        let bare = first.trim_matches(['"', '\'']);
        let plain = bare.is_empty() || bare == "true" || bare == "false" || bare.parse::<f64>().is_ok();
        let quoted = |text: &str| text.starts_with(['"', '\'', '`', '\\']);
        let accepted = match separator.as_str().trim_matches(|ch: char| !matches!(ch, ':' | '=' | '>')) {
            // `Token::new()` is a path in source code.
            ":" if value.starts_with(':') => false,
            // `token => token.id` is a function.
            "=>" => quoted(separator.as_str()) || quoted(value),
            _ => true,
        };
        let is_pass = |word: &String| word == "pass";
        let owns = || {
            let (words, _) = credential_words(name.as_str());
            if words.last().is_some_and(is_pass) && plain {
                // `TESTS_PASS=12` counts something.
                return false;
            }
            is_credential_name(name.as_str()) || (words.len() == 1 && is_pass(&words[0]) && separator.as_str() == "=")
        };
        if accepted && owns() {
            return Some(Assignment { name: name.range(), value: search });
        }
    }
    None
}

/// Words that follow a flag in a sentence about it (`use --token to sign in`).
const SENTENCE_WORDS: &[&str] = &[
    "a",
    "after",
    "and",
    "are",
    "argument",
    "as",
    "before",
    "but",
    "by",
    "can",
    "flag",
    "for",
    "from",
    "if",
    "in",
    "instead",
    "is",
    "must",
    "not",
    "of",
    "on",
    "option",
    "or",
    "parameter",
    "should",
    "so",
    "the",
    "then",
    "to",
    "value",
    "was",
    "when",
    "which",
    "with",
    "without",
];

/// Mask the word after a flag that takes a credential (`--password hunter2`).
pub(crate) fn mask_flag_values(text: &str, placeholder: &str) -> String {
    static FLAG: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r#"--([A-Za-z][A-Za-z0-9_-]*)[ \t]+("[^"\r\n]*"|'[^'\r\n]*'|[^\s"',;<>]+)"#).ok());
    let Some(flag) = FLAG.as_ref().filter(|_| text.contains("--")) else { return text.to_owned() };
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for found in flag.captures_iter(text) {
        let (Some(whole), Some(name), Some(value)) = (found.get(0), found.get(1), found.get(2)) else { continue };
        let before = text[..whole.start()].chars().next_back();
        let owns = !name.as_str().to_ascii_lowercase().ends_with("credentials")
            && (is_credential_name(name.as_str()) || name.as_str() == "pass");
        let readable = value.as_str().starts_with(['-', '[', '$', '*'])
            || SENTENCE_WORDS.contains(&value.as_str().to_ascii_lowercase().trim_end_matches(['.', ':']));
        if owns && !readable && !before.is_some_and(|ch| ch.is_alphanumeric() || ch == '-') {
            out.push_str(&text[copied..value.start()]);
            out.push_str(placeholder);
            copied = value.end();
        }
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only: main lists spellings, and these are not among them (.orch/ELECTRON-DEFECTS.md).
    #[test]
    fn a_name_is_judged_by_its_words() {
        for name in [
            "botToken",
            "dbPassword",
            "PGPASSWORD",
            "PGPASS",
            "DB_PASS",
            "SMTP_PASS",
            "smtp_pass",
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
            "linearAPIKey",
            "accessKey",
            "X-Api-Key",
            "db password",
            "authorization",
            "Set-Cookie",
            "session_id",
            "DATABASE_URL",
        ] {
            assert!(is_credential_name(name), "{name}");
        }
        for name in [
            "max_tokens",
            "maxTokens",
            "tokenCount",
            "token_count",
            "tokens",
            "next_page_token",
            "nextPageToken",
            "primaryKey",
            "PRIMARY_KEY",
            "CACHE_KEY",
            "sort_key",
            "key",
            "render_pass",
            "pass",
            "compass",
            "mytoken",
            "password_file",
            "AUTH_MODE",
            "url",
            "",
            "42",
        ] {
            assert!(!is_credential_name(name), "{name}");
        }
    }

    #[test]
    fn a_flag_hides_its_value_but_not_a_sentence_about_it() {
        for (input, expected) in [
            ("run --password hunter2 -v", "run --password [x] -v"),
            ("--api-key 'a b' --token q7Zp", "--api-key [x] --token [x]"),
            ("use --token to sign in", "use --token to sign in"),
            ("--token --verbose", "--token --verbose"),
            ("--max-tokens 4096 --token $TOKEN", "--max-tokens 4096 --token $TOKEN"),
            ("a--token b", "a--token b"),
        ] {
            assert_eq!(mask_flag_values(input, "[x]"), expected);
        }
    }
}

//! Which names own a credential: one rule for every redactor, for JSON fields and for connector
//! settings.
//!
//! A name is read word by word (`linearAPIKey` and `LINEAR_API_KEY` are both `linear api key`), so
//! no prefix, suffix or spelling hides it, and `maxTokens` or `next_page_token` stay readable. Main
//! has a list of spellings instead (`.orch/ELECTRON-DEFECTS.md`).
//!
//! Where the value of such a name starts and ends is in [`crate::credential::value`].

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::credential::value::{escape_rest, is_mixed, mixes_digits};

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

/// Words after a credential's name that do not change what it is (`SECRET_KEY_BASE`, `API_KEY_2`,
/// `API_TOKEN_V2`).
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
    "v",
    "value",
];
/// Words behind a secret-ish one that make it a setting beside a credential (`AUTH_MODE`, `TOKEN_TTL`),
/// or that describe one (`secretName`).
const DESCRIPTIONS: &[&str] = &[
    "mode",
    "path",
    "paths",
    "version",
    "timeout",
    "ttl",
    "expiry",
    "expires",
    "lifetime",
    "enabled",
    "disabled",
    "type",
    "name",
    "url",
    "uri",
    "host",
    "port",
    "header",
    "headers",
    "scope",
    "scopes",
    "issuer",
    "audience",
    "redirect",
    "callback",
    "method",
    "scheme",
    "format",
    "algorithm",
    "alg",
    "file",
    "dir",
    "directory",
    "pattern",
    "patterns",
    "glob",
    "prefix",
    "suffix",
    "length",
    "count",
    "limit",
    "interval",
    "delay",
    "seconds",
    "ms",
];
/// One word that is a credential, also at the end of a longer lower-case word (`dbpassword`).
const WORD_ENDINGS: &[&str] = &[
    "accesskey",
    "accesstoken",
    "apikey",
    "apisecret",
    "apitoken",
    "appsecret",
    "authtoken",
    "bottoken",
    "clientsecret",
    "dbpass",
    "dbpwd",
    "passphrase",
    "passwd",
    "password",
    "privatekey",
    "refreshtoken",
    "secretkey",
    "sessiontoken",
];
const WORDS: &[&str] = &[
    "authorization",
    "cookie",
    "credential",
    "credentials",
    "creds",
    "jwt",
    "pgpass",
    "pwd",
    "secret",
    "secrets",
    "token",
];
/// What makes a `key` a credential. A database, cache or message key is not one.
const KEY_KINDS: &[&str] = &[
    "access",
    "account",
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

/// `TESTS_PASS` and `RENDER_PASS`, the only environment names in `_PASS` that are not a password.
const ORDINARY_PASSES: &[&str] =
    &["build", "check", "checks", "compiler", "first", "lint", "render", "second", "shader", "shadow", "test", "tests"];
/// Whose personal access token a `pat` is, outside environment names.
const PAT_KINDS: &[&str] = &["ado", "azure", "devops", "git", "github", "gitlab"];
/// What makes a `token` a piece of text or a place in a list, which a reader needs: `next_page_token`,
/// `cost_per_token`, `eos_token`.
const ORDINARY_TOKENS: &[&str] = &[
    "bos",
    "cls",
    "continuation",
    "eos",
    "first",
    "last",
    "mask",
    "max",
    "min",
    "next",
    "pad",
    "page",
    "per",
    "sep",
    "total",
    "unk",
];
/// A first word that asks or tells something about a credential: `hasCredentials`, `--no-password`.
const QUESTIONS: &[&str] = &["generate", "has", "is", "needs", "no", "requires", "show"];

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

/// Whether a name ends in a word for a setting beside a credential, or for what describes one.
pub fn describes_setting(name: &str) -> bool {
    name_words(name).last().is_some_and(|last| DESCRIPTIONS.contains(&last.as_str()))
}

/// Whether `name` in a block of settings describes the credential next to it (`user: bob7`).
pub(crate) fn describes_credential(name: &str) -> bool {
    const OWNERS: &[&str] = &["domain", "email", "kind", "login", "region", "server", "user", "username"];
    describes_setting(name) || name_words(name).last().is_some_and(|last| OWNERS.contains(&last.as_str()))
}

/// Whether a name says only that its value is one: `value`, `current`, `previous`.
pub(crate) fn is_value_word(name: &str) -> bool {
    matches!(name_words(name).as_slice(), [word] if SUFFIXES.contains(&word.as_str()))
}

/// Whether a name (`botToken`, `X-Api-Key`, `db password`) owns a credential.
pub fn is_credential_name(name: &str) -> bool {
    let (words, environment) = credential_words(name);
    let Some((last, before)) = words.split_last() else { return false };
    let kind = before.last().map(String::as_str);
    let is = |list: &[&str]| kind.is_some_and(|kind| list.contains(&kind));
    if matches!(ordinary(&words, environment), Ordinary::Always) {
        return false;
    }
    match last.as_str() {
        // `PUBLIC_SSH_KEY`
        "key" if is(&["gpg", "pgp", "rsa", "ssh"]) && before.iter().any(|word| word == "public") => false,
        "key" => is(KEY_KINDS) || (environment && kind.is_some() && !is(ORDINARY_KEYS)),
        "keys" => is(KEY_KINDS),
        "pass" => is(PASS_KINDS) || (environment && kind.is_some() && !is(ORDINARY_PASSES)),
        "passwords" => true,
        "pat" => is(PAT_KINDS) || (environment && kind.is_some()),
        // A kubeconfig's `client-key-data`; `SecretString` of a cloud's secret store.
        "data" => words.ends_with(&["client".into(), "key".into(), "data".into()]),
        "binary" => is(&["secret"]),
        "string" => is(&["connection", "secret"]),
        "url" => is(&["database", "db"]),
        "id" => is(&["session"]) || words.ends_with(&["access".into(), "key".into(), "id".into()]),
        last => WORDS.contains(&last) || WORD_ENDINGS.iter().any(|ending| last.ends_with(ending)),
    }
}

/// Whether a name that ends in a credential's words is one that a reader needs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ordinary {
    Never,
    /// A piece of text or a place in a list: `next_page_token`.
    Always,
    /// With a number: `MAX_TOKEN=128000`.
    WithNumber,
    /// With a short number or a truth value: `NEXT_TOKEN=3`, `needsAuthToken: true`.
    WithConstant,
    /// With a plain word too: `hasPassword: maybe`, `--no-password mydb`.
    WithWord,
}

fn ordinary(words: &[String], environment: bool) -> Ordinary {
    let Some((last, before)) = words.split_last() else { return Ordinary::Always };
    if last == "token" && before.last().is_some_and(|kind| ORDINARY_TOKENS.contains(&kind.as_str())) {
        // `FB_PAGE_TOKEN` opens a page.
        let counts = before.last().is_some_and(|kind| ["max", "min", "per", "total"].contains(&kind.as_str()));
        return match environment {
            true if counts => Ordinary::WithNumber,
            true => Ordinary::WithConstant,
            false => Ordinary::Always,
        };
    }
    let is_question = |word: &String| QUESTIONS.contains(&word.as_str());
    // `NO_REPLY_PASSWORD` asks nothing: the question stands right before the credential.
    let asked = if last == "key" { before.len().saturating_sub(1) } else { before.len() };
    match before.first().filter(|first| is_question(first)) {
        Some(_) if asked == 1 && !environment => Ordinary::WithWord,
        Some(_) => Ordinary::WithConstant,
        None => Ordinary::Never,
    }
}

impl Ordinary {
    /// Whether a name of this kind owns no credential when this text is its value.
    fn is_so(self, value: &str) -> bool {
        let word = || -> String {
            value.chars().take(64).take_while(|ch| !ch.is_whitespace() && !matches!(ch, ',' | ';')).collect()
        };
        match self {
            Self::Never => false,
            Self::Always => true,
            Self::WithNumber => word().trim_matches(['"', '\'']).parse::<f64>().is_ok() || is_constant(&word()),
            Self::WithConstant => is_constant(&word()),
            Self::WithWord => {
                let word = word();
                is_constant(&word) || (word.len() < 64 && !is_mixed(&word))
            }
        }
    }
}

/// A short number, a truth value, nothing, or a mark such as `</s>`.
pub(crate) fn is_constant(word: &str) -> bool {
    let word = word.trim_matches(['\\', '"', '\'', '`']);
    word.is_empty()
        || (word.len() <= 4 && word.parse::<f64>().is_ok())
        || (word.starts_with('<') && !is_mixed(word))
        || ["true", "false", "null", "none", "yes", "no", "on", "off"]
            .iter()
            .any(|known| word.eq_ignore_ascii_case(known))
}

/// Whether the name that ends at `end`, with its value at `value`, is one a reader needs, although it ends
/// in `token` or `password`.
pub(crate) fn names_ordinary_value(text: &str, end: usize, value: usize) -> bool {
    // A name is short: a longer run is hostile text, which must not be read again and again.
    let bytes = text.as_bytes();
    let length = bytes[..end]
        .iter()
        .rev()
        .take(64)
        .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        .count();
    let start = end - length;
    let start = (start + escape_rest(bytes, start)).min(end);
    let (words, environment) = credential_words(&text[start..end]);
    ordinary(&words, environment).is_so(&text[value..]) || (environment && names_setting(&words, &text[value..]))
}

/// `WIDTH_KEY = "notes.sidebar.width"`: a key of no known kind, with the name of a setting.
fn names_setting(words: &[String], value: &str) -> bool {
    let [.., kind, last] = words else { return false };
    let Some(value) = value.strip_prefix(['"', '\'']) else { return false };
    let length = value.bytes().take(65).take_while(|byte| byte.is_ascii_lowercase() || b"._-".contains(byte)).count();
    let dotted = value[..length].split('.').filter(|part| !part.is_empty()).count() >= 2;
    last == "key" && !KEY_KINDS.contains(&kind.as_str()) && dotted && value[length..].starts_with(['"', '\''])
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
    // Without and with full-width separators, which make the search slower.
    static ASSIGNMENT: LazyLock<[Option<Regex>; 2]> = LazyLock::new(|| {
        ["", "|：|＝"].map(|wide| {
            let name = r"([A-Za-z][A-Za-z0-9]*(?:[_.-]+[A-Za-z0-9]+)*)";
            // `config["password"] = …` has a bracket behind the quote.
            let end = r#"(?:\\*["'`]\]?)?(?:\*{1,2}|_{1,2}|~~)?"#;
            Regex::new(&format!(r"{name}({end}\s*(?::=|=>|:|={{1,3}}{wide})\s*)")).ok()
        })
    });
    let [Some(narrow), Some(wide)] = &*ASSIGNMENT else { return None };
    let next = |search: usize| {
        let found = narrow.captures_at(text, search);
        let end = found.as_ref().and_then(|found| found.get(0)).map_or(text.len(), |whole| whole.end());
        let is_wide = ["：", "＝"].iter().any(|separator| text[search..end].contains(separator));
        if is_wide { wide.captures_at(text, search) } else { found }
    };
    let mut search = from;
    while let Some(found) = next(search) {
        let (whole, name, separator) = (found.get(0)?, found.get(1)?, found.get(2)?);
        search = whole.end();
        let start = name.start() + escape_rest(text.as_bytes(), name.start());
        if start >= name.end() {
            continue;
        }
        let name = labelled_key_start(text, from, &(start..name.end()))..name.end();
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
            "=>" => quoted(separator.as_str()) || quoted(value) || is_mapped_value(text, name.start, value),
            _ => true,
        };
        let is_pass = |word: &String| word == "pass";
        let owns = || {
            let written = &text[name.clone()];
            let (words, _) = credential_words(written);
            let counted = |word: &String| is_pass(word) || ["keys", "passwords", "secrets"].contains(&word.as_str());
            if words.last().is_some_and(counted) && plain {
                // `TESTS_PASS=12` and `apiKeys: 3` count something.
                return false;
            }
            (is_credential_name(written) && !names_ordinary_value(text, name.end, search))
                || (words.len() == 1 && is_pass(&words[0]) && separator.as_str() == "=")
        };
        if accepted && owns() {
            return Some(Assignment { name, value: search });
        }
    }
    None
}

/// Whether the word behind `name => ` is the value of a map, not the body of a function.
fn is_mapped_value(text: &str, name: usize, value: &str) -> bool {
    // Hostile text has thousands of these in one line.
    let line = value[..value.floor_char_boundary(256)]
        .lines()
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', ',', ';', ')']);
    let word = line.split([' ', '\t']).next().unwrap_or_default();
    let tail = word.trim_start_matches(|ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '!'));
    if tail.len() < word.len() && tail.starts_with(['(', '.', '[']) {
        // `sha256(token)` and `t1.id`, but `hunter(q7Zp0)` is a password.
        return tail.starts_with('(') && mixes_digits(tail);
    }
    let number = word.len() >= 5 && word.bytes().all(|byte| byte.is_ascii_digit());
    let words = line.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b' ') && mixes_digits(line);
    let before = text[..name].trim_end_matches([' ', '\t', '-', '+', ':']);
    let leads = before.is_empty() || before.ends_with(['\n', '\r']);
    number
        || words
        || mixes_digits(word)
        || (is_mixed(word) && word.len() >= 5)
        || (leads && !word.is_empty() && word == line && !word.starts_with(['{', '(']))
}

/// Where the name of `Secret Access Key: …` starts, not before `from`: a lone `key` with up to two words
/// in front of it. A key without a kind stays one word: `Press key: Enter`.
fn labelled_key_start(text: &str, from: usize, name: &Range<usize>) -> usize {
    if !["key", "keys"].iter().any(|key| text[name.clone()].eq_ignore_ascii_case(key)) {
        return name.start;
    }
    let bytes = text.as_bytes();
    let (mut start, mut label) = (name.start, name.start);
    for _ in 0..2 {
        let Some(blank) = label.checked_sub(1).filter(|at| bytes[*at] == b' ') else { break };
        let letters = bytes[..blank].iter().rev().take(17).take_while(|byte| byte.is_ascii_alphabetic()).count();
        if letters == 0 || letters > 16 || blank - letters < from {
            break;
        }
        label = blank - letters;
        if is_credential_name(&text[label..name.end]) {
            start = label;
        }
    }
    start
}

/// First words of a sentence behind a colon: `**Credentials:** they stay in the profile`.
const SENTENCE_STARTS: &[&str] = &[
    "all", "always", "an", "any", "each", "every", "it", "its", "never", "no", "only", "please", "that", "there",
    "these", "they", "this", "those", "we", "you", "your",
];

/// Whether `text` starts with a sentence: one of its usual first words, then at least three more words
/// of plain letters on the same line.
pub(crate) fn is_ordinary_sentence(text: &str) -> bool {
    let mut words = text.lines().next().unwrap_or_default().split_whitespace();
    let first = words.next().unwrap_or_default().to_ascii_lowercase();
    (SENTENCE_STARTS.contains(&first.as_str()) || SENTENCE_WORDS.contains(&first.as_str()))
        && words.by_ref().take(3).filter(|word| is_plain_word(word)).count() == 3
}

/// Whether at least five words of a sentence follow a label: `**Token**: the first \`light\` one we know`.
pub(crate) fn has_plain_words(text: &str) -> bool {
    let words = text.lines().next().unwrap_or_default().split_whitespace().take(5);
    words.filter(|word| is_plain_word(word.trim_matches('`'))).count() == 5
}

/// A word of a sentence: letters, with punctuation behind them.
pub(crate) fn is_plain_word(word: &str) -> bool {
    let letters = word.trim_end_matches(['.', ',', ':', '!', '?', ')']);
    !letters.is_empty() && letters.chars().all(|ch| ch.is_alphabetic() || matches!(ch, '-' | '\''))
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

/// Mask the word after a flag that takes a credential (`--password hunter2`, `-token x`).
pub(crate) fn mask_flag_values(text: &str, placeholder: &str) -> String {
    static FLAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(--?)([A-Za-z][A-Za-z0-9_-]*)",
            // The value may stand on the next line of a shell command.
            r"(?:[ \t]+(?:\\\r?\n[ \t]*)?)(?:(?i:Bearer|Basic)[ \t]+)?",
            r#"("[^"\r\n]*"?|'[^'\r\n]*'?|[^\s"'<>][^\s"']*)"#,
        ))
        .ok()
    });
    let Some(flag) = FLAG.as_ref().filter(|_| text.contains('-')) else { return text.to_owned() };
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut search) = (0, 0);
    while let Some(found) = flag.captures_at(text, search) {
        let (Some(whole), Some(dashes), Some(name), Some(value)) =
            (found.get(0), found.get(1), found.get(2), found.get(3))
        else {
            break;
        };
        // The word may be a flag itself, with a value of its own.
        search = value.start();
        let before = text[..whole.start()].chars().next_back();
        let starts = match dashes.as_str() {
            "--" => before.is_none_or(|ch| !ch.is_alphanumeric() && ch != '-'),
            _ => before.is_none_or(|ch| ch.is_whitespace() || matches!(ch, '"' | '\'')),
        };
        let word = value.as_str().trim_end_matches([',', ';']);
        if starts && takes_credential(name.as_str(), word) && !word.is_empty() && !is_readable_argument(word) {
            out.push_str(&text[copied..value.start()]);
            out.push_str(placeholder);
            copied = value.start() + word.len();
            search = value.end();
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Whether a flag of this name has the credential `value` behind it: `--no-password` has none, and
/// `--generate-secret true` says something about one.
fn takes_credential(name: &str, value: &str) -> bool {
    let (words, environment) = credential_words(name);
    let kind = ordinary(&words, environment);
    let refuses = kind == Ordinary::WithWord && words[0] == "no";
    is_credential_flag(name) && !refuses && !kind.is_so(value)
}

/// Whether a flag of this name takes a credential. `--credentials` takes a file.
pub(crate) fn is_credential_flag(name: &str) -> bool {
    !name.to_ascii_lowercase().ends_with("credentials") && (is_credential_name(name) || name == "pass")
}

/// Whether the word behind such a flag is a word of a sentence, a variable, another flag, or masked.
pub(crate) fn is_readable_argument(word: &str) -> bool {
    // `-q7Zp0xW3` is a value that starts with a dash.
    let flag = word.starts_with('-') && (word.starts_with("--") || word.len() < 8 || !holds_digit(word));
    flag || word.starts_with(['[', '$', '*'])
        || matches!(word, "true" | "false")
        || SENTENCE_WORDS.contains(&word.to_ascii_lowercase().trim_end_matches(['.', ':']))
}

pub(crate) fn holds_digit(word: &str) -> bool {
    word.bytes().any(|byte| byte.is_ascii_digit())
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

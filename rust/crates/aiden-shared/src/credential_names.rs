//! Which names own a credential: one rule for every redactor, for JSON fields and for connector
//! settings.
//!
//! A name is read word by word (`linearAPIKey` and `LINEAR_API_KEY` are both `linear api key`), so
//! no prefix, suffix or spelling hides it, and `maxTokens` or `next_page_token` stay readable. Main
//! has a list of spellings instead (`.orch/ELECTRON-DEFECTS.md`), which stands in
//! [`crate::credential::floor`] and holds whatever this file says.
//!
//! What is hidden behind such a name is in [`crate::credential::extra`].

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::credential::blocks::is_file_path;
use crate::credential::value::{is_mixed, is_opaque, mixes_digits};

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
/// A first word that asks or tells something about a credential: `hasCredentials`, `--no-password`, `hashPassword`.
const QUESTIONS: &[&str] = &["generate", "has", "hash", "is", "needs", "no", "requires", "show"];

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

/// Whether an item of a list is the name of a secret, not one itself: `db_password`, `S3_BUCKET`, `K8S_TOKEN`.
pub(crate) fn is_listed_name(item: &str) -> bool {
    let named = item.len() <= 64
        && item.starts_with(|ch: char| ch.is_ascii_alphabetic())
        && item.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_-./".contains(&byte));
    let constant = item.contains('_') && !item.bytes().any(|byte| byte.is_ascii_lowercase());
    // `db2creds4x` has a word in it.
    let holds_word = |part: &str| {
        part.len() < 16
            && !part.bytes().any(|byte| byte.is_ascii_uppercase())
            && part.split(|ch: char| ch.is_ascii_digit()).any(|letters| letters.len() >= 4)
    };
    let is_part = |part: &str| {
        part.bytes().filter(u8::is_ascii_digit).count() <= 2
            && (!mixes_digits(part) || (constant && part.len() <= 5) || holds_word(part))
    };
    named && item.split(['_', '-', '.', '/']).all(is_part)
}

/// What a name says about its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// It is a credential.
    Certain,
    /// It may be one: only a value that looks like nothing but a key is hidden (`FB_PAGE_TOKEN`, `GROQ_KEY`,
    /// `hasPassword`).
    Doubtful,
}

/// Whether a name (`botToken`, `X-Api-Key`, `db password`) owns a credential.
pub fn is_credential_name(name: &str) -> bool {
    owner(name).is_some() && !is_place(name)
}

/// `next_page_token`, `nextPageToken`: the place in a list, which is no credential where only the name counts.
fn is_place(name: &str) -> bool {
    let (words, environment) = credential_words(name);
    let [first, between @ .., last] = words.as_slice() else { return false };
    !environment
        && last == "token"
        && ["continuation", "next", "previous"].contains(&first.as_str())
        && between.iter().all(|word| word == "page")
}

pub(crate) fn owner(name: &str) -> Option<Owner> {
    let (words, environment) = credential_words(name);
    let (last, before) = words.split_last()?;
    let kind = before.last().map(String::as_str);
    let is = |list: &[&str]| kind.is_some_and(|kind| list.contains(&kind));
    // An environment name in `_KEY` or `_PASS`, whatever it is for.
    let any = |ordinary: &[&str]| (environment && kind.is_some() && !is(ordinary)).then_some(Owner::Doubtful);
    let certain = |is: bool| is.then_some(Owner::Certain);
    let owner = match last.as_str() {
        // `PUBLIC_SSH_KEY`
        "key" if is(&["gpg", "pgp", "rsa", "ssh"]) && before.iter().any(|word| word == "public") => None,
        "key" => certain(is(KEY_KINDS)).or_else(|| any(ORDINARY_KEYS)),
        "keys" => certain(is(KEY_KINDS)),
        "pass" => certain(is(PASS_KINDS)).or_else(|| any(ORDINARY_PASSES)),
        "passwords" => Some(Owner::Certain),
        "pat" => certain(is(PAT_KINDS)).or_else(|| any(&[])),
        // A kubeconfig's `client-key-data`; `SecretString` of a cloud's secret store.
        "data" => certain(words.ends_with(&["client".into(), "key".into(), "data".into()])),
        "binary" => certain(is(&["secret"])),
        "string" => certain(is(&["connection", "secret"])),
        "url" => certain(is(&["database", "db"])),
        "id" => certain(is(&["session"]) || words.ends_with(&["access".into(), "key".into(), "id".into()])),
        // `PublicKeyToken` is a part of the name of a .NET assembly.
        "token" if is(&["public"]) || words.ends_with(&["public".into(), "key".into(), "token".into()]) => None,
        "publickeytoken" => None,
        // The `existingSecret` of a Helm chart is a name.
        "secret" if is(&["existing"]) => None,
        "token" if is(ORDINARY_TOKENS) => Some(Owner::Doubtful),
        last => certain(WORDS.contains(&last) || WORD_ENDINGS.iter().any(|ending| last.ends_with(ending))),
    };
    let asks = before.first().is_some_and(|first| QUESTIONS.contains(&first.as_str()));
    owner.map(|owner| if asks { Owner::Doubtful } else { owner })
}

/// A short number, a truth value, nothing, or a mark such as `</s>`.
pub(crate) fn is_constant(word: &str) -> bool {
    let word = word.trim_matches(['\\', '"', '\'', '`']);
    word.is_empty()
        || (word.len() <= 4 && word.parse::<f64>().is_ok())
        || (word.starts_with('<') && !is_mixed(word))
        || ["true", "false", "null", "none", "undefined", "yes", "no", "on", "off"]
            .iter()
            .any(|known| word.eq_ignore_ascii_case(known))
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
    "via",
    "was",
    "when",
    "which",
    "with",
    "without",
];

/// Every word after a flag that takes a credential (`--password hunter2`, `-token x`).
pub(crate) fn flag_values(text: &str) -> Vec<Range<usize>> {
    static FLAG: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(--?)([A-Za-z][A-Za-z0-9_-]*)[ \t]+(?:(?i:Bearer|Basic)[ \t]+)?",
            r#"("[^"\r\n]*"?|'[^'\r\n]*'?|[^\s"'<>][^\s"']*)"#,
        ))
        .ok()
    });
    let mut values = Vec::new();
    let Some(flag) = FLAG.as_ref().filter(|_| text.contains('-')) else { return values };
    let mut search = 0;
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
        let word = value.as_str().trim_end_matches([',', ';', '`']);
        // `--credentials` takes a file, but this is none.
        let is_key = || {
            let word = word.trim_matches(['"', '\'']);
            is_opaque(word) && !word.strip_prefix('/').unwrap_or(word).contains(['/', '.'])
        };
        let owns = is_credential_flag(name.as_str()) || (owner(name.as_str()).is_some() && is_key());
        if !starts || !owns {
            continue;
        }
        // `[--token TOKEN]`
        let word = if before == Some('[') { word.trim_end_matches(']') } else { word };
        let rest = &text[value.start() + word.len()..];
        // `the --password options of a tool`
        let sentence = is_plain_word(word) && rest.split_whitespace().next().is_some_and(is_plain_word);
        let usage = sentence || is_usage_word(name.as_str(), word, rest) || is_file_path(word);
        // `--no-password mydb`
        let doubtful = owner(name.as_str()) == Some(Owner::Doubtful) && !mixes_digits(word);
        if !word.is_empty() && !usage && !doubtful && !is_readable_argument(word) {
            values.push(value.start()..value.start() + word.len());
            search = value.end();
        }
    }
    values
}

/// Whether the word behind a flag stands for its value in a help text: `--password PASSWORD`, `--token string`,
/// `--password text   The password`. `rest` is what follows the word.
fn is_usage_word(flag: &str, word: &str, rest: &str) -> bool {
    let words = name_words(word);
    let named = !word.bytes().any(|byte| byte.is_ascii_lowercase()) && {
        let of_flag = name_words(flag);
        words.iter().all(|word| of_flag.contains(word) || ["value", "string"].contains(&word.as_str()))
    };
    let column = || {
        word.bytes().all(|byte| byte.is_ascii_lowercase())
            && rest.trim_start_matches(' ').starts_with(|ch: char| ch.is_ascii_alphabetic())
            && rest.starts_with("  ")
    };
    !words.is_empty() && (named || matches!(word, "string" | "value") || column())
}

/// Whether a flag of this name takes a credential. `--credentials` takes a file.
pub(crate) fn is_credential_flag(name: &str) -> bool {
    !name.to_ascii_lowercase().ends_with("credentials") && (owner(name).is_some() || name == "pass")
}

/// Whether the word behind such a flag is a word of a sentence, a variable, another flag, or masked.
pub(crate) fn is_readable_argument(word: &str) -> bool {
    // `-q7Zp0xW3` is a value that starts with a dash.
    let flag = word.starts_with('-') && (word.starts_with("--") || word.len() < 8 || !holds_digit(word));
    // The shell's line goes on.
    flag || !word.contains(char::is_alphanumeric)
        || word.starts_with(['[', '$', '*'])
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
            (
                "--credentials ./sa.json --credentials /etc/q7Zp0x.json",
                "--credentials ./sa.json --credentials /etc/q7Zp0x.json",
            ),
            ("--credentials /q7Zp0xW3vN8", "--credentials [x]"),
        ] {
            let mut shown = input.to_owned();
            for value in flag_values(input).into_iter().rev() {
                shown.replace_range(value, "[x]");
            }
            assert_eq!(shown, expected);
        }
    }
}

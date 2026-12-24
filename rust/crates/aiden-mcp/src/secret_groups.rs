//! Runtime secrets of MCP connections (`main/services/mcp-secret-groups.ts` and the extractors of
//! `subagent-mcp-credential-core.ts`).
//!
//! A live connection owns the group `mcp:<server id>` and its sign-in tokens `…:oauth`. Every
//! disposable connection (Settings test, Bot catalog, child agent) opens its own scope, so it never
//! replaces or removes what a live connection registered.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_shared::redaction::{clear_secret_group, replace_secret_group};
use regex::Regex;
use url::Url;

use crate::server::McpServer;

const PUBLIC_PROTOCOL_HEADER_NAMES: &[&str] = &[
    "accept",
    "accept-charset",
    "accept-encoding",
    "accept-language",
    "anthropic-version",
    "cache-control",
    "connection",
    "content-encoding",
    "content-length",
    "content-type",
    "host",
    "if-match",
    "if-modified-since",
    "if-none-match",
    "if-range",
    "if-unmodified-since",
    "keep-alive",
    "mcp-protocol-version",
    "pragma",
    "te",
    "trailer",
    "traceparent",
    "tracestate",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "via",
    "x-api-version",
];
const INHERITED_OS_ENV_VARS: &[&str] = &[
    "APPDATA",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "LANG",
    "LC_ALL",
    "LOCALAPPDATA",
    "LOGNAME",
    "NODE_ENV",
    "OLDPWD",
    "PATH",
    "PROCESSOR_ARCHITECTURE",
    "PROGRAMFILES",
    "PWD",
    "SHELL",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TERM",
    "TMP",
    "TMPDIR",
    "USER",
    "USERNAME",
    "USERPROFILE",
];
const SECRET_NAME_SEGMENTS: &[&str] = &[
    "authorization",
    "auth",
    "apikey",
    "bearer",
    "cookie",
    "cookies",
    "credential",
    "credentials",
    "jwt",
    "key",
    "keys",
    "passphrase",
    "passwd",
    "password",
    "pat",
    "private",
    "secret",
    "secrets",
    "session",
    "sig",
    "signature",
    "token",
    "tokens",
];
/// Settings beside a secret-ish word (`AUTH_MODE`, `SECRET_PATH`, `TOKEN_TTL`) are not credentials.
const NON_SECRET_NAME_SUFFIXES: &[&str] = &[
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

/// `nameSegments`: `linearAPIKey` and `LINEAR_API_KEY` are both `linear api key`.
fn name_segments(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut segments = vec![String::new()];
    for (index, &ch) in chars.iter().enumerate() {
        if !ch.is_ascii_alphanumeric() {
            segments.push(String::new());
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
            segments.push(String::new());
        }
        if let Some(segment) = segments.last_mut() {
            segment.push(ch.to_ascii_lowercase());
        }
    }
    segments.retain(|segment| !segment.is_empty());
    segments
}

/// `hasSecretNameIntent`: a config, query or flag name that says it holds a secret.
fn has_secret_name_intent(name: &str) -> bool {
    let segments = name_segments(name);
    segments.last().is_some_and(|last| !NON_SECRET_NAME_SUFFIXES.contains(&last.as_str()))
        && segments.iter().any(|segment| SECRET_NAME_SEGMENTS.contains(&segment.as_str()))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let escaped = (bytes[at] == b'%')
            .then(|| input.get(at + 1..at + 3))
            .flatten()
            .filter(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        out.push(escaped.unwrap_or(bytes[at]));
        at += if escaped.is_some() { 3 } else { 1 };
    }
    String::from_utf8(out).unwrap_or_else(|_| input.to_owned())
}

/// `subagentMcpEndpointCredentials`: URL userinfo and secret-named query values. Ordinary
/// selectors (`tenant`, `format`, `version`) stay data.
pub fn extract_endpoint_secrets(url: &str) -> Result<Vec<String>, url::ParseError> {
    let parsed = Url::parse(url)?;
    let userinfo = [parsed.username(), parsed.password().unwrap_or_default()];
    let mut values: Vec<String> = userinfo.into_iter().filter(|value| !value.is_empty()).map(percent_decode).collect();
    for (name, value) in parsed.query_pairs() {
        if !value.is_empty() && has_secret_name_intent(&name) {
            values.push(value.into_owned());
        }
    }
    Ok(values)
}

/// `extractConfiguredHeaderSecrets`: values of secret-named headers, and the credential behind a
/// `Basic`, `Bearer` or `token` scheme.
pub fn extract_header_secrets(headers: &BTreeMap<String, String>) -> Vec<String> {
    let mut values: Vec<String> = headers
        .iter()
        .filter(|(name, _)| {
            !PUBLIC_PROTOCOL_HEADER_NAMES.contains(&name.to_ascii_lowercase().as_str()) && has_secret_name_intent(name)
        })
        .map(|(_, value)| value.clone())
        .collect();
    let credentials: Vec<String> = values
        .iter()
        .filter_map(|value| {
            let (scheme, credential) = value.split_once(char::is_whitespace)?;
            let known = ["basic", "bearer", "token"].iter().any(|name| scheme.eq_ignore_ascii_case(name));
            let credential = credential.trim_start();
            (known && !credential.is_empty()).then(|| credential.to_owned())
        })
        .collect();
    values.extend(credentials);
    values
}

/// `extractMcpEnvSecrets`: values of secret-named variables, never the login profile.
pub fn extract_env_secrets(env: &BTreeMap<String, String>) -> Vec<String> {
    env.iter()
        .filter(|(name, value)| {
            !value.is_empty()
                && !INHERITED_OS_ENV_VARS.contains(&name.to_ascii_uppercase().as_str())
                && has_secret_name_intent(name)
        })
        .map(|(_, value)| value.clone())
        .collect()
}

fn unquote(value: &str) -> &str {
    ['"', '\''].into_iter().find_map(|quote| value.strip_prefix(quote)?.strip_suffix(quote)).unwrap_or(value)
}

fn collect_assignments(text: &str, values: &mut Vec<String>, nested: bool) {
    static ASSIGNMENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"(?:^|[\s"'`;,(])(?:--?)?([A-Za-z][A-Za-z0-9_.-]*)="#,
            r#"("(?:\\.|[^"])*"|'(?:\\.|[^'])*'|[^\s"'`;,)]+)"#,
        ))
        .ok()
    });
    let Some(pattern) = ASSIGNMENT.as_ref() else { return };
    for found in pattern.captures_iter(text) {
        let value = unquote(&found[2]);
        if !value.is_empty() && has_secret_name_intent(&found[1]) {
            values.push(value.to_owned());
        }
        // `--env=API_KEY=value` carries another assignment behind the first `=`.
        if !nested && value.contains('=') {
            collect_assignments(value, values, true);
        }
    }
}

/// `extractMcpArgsSecrets`: `--token=x`, `--api-key x` and `KEY=x` on a stdio command line.
pub fn extract_args_secrets(args: &[String]) -> Vec<String> {
    let mut values = Vec::new();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        collect_assignments(arg, &mut values, false);
        let flag = arg.strip_prefix("--").or_else(|| arg.strip_prefix('-')).filter(|name| {
            name.starts_with(|ch: char| ch.is_ascii_alphabetic())
                && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        });
        if flag.is_some_and(has_secret_name_intent)
            && let Some(value) = args.next_if(|value| !value.is_empty() && !value.starts_with('-'))
        {
            values.push(value.clone());
        }
    }
    values
}

/// `oauthTokenEntries`: the `…token` and `…secret` strings of a token payload, by name.
pub fn oauth_token_entries(tokens: &Object) -> Vec<(String, String)> {
    let mut entries: Vec<(String, String)> = tokens
        .iter()
        .filter(|(name, _)| {
            let name = name.to_ascii_lowercase();
            name.ends_with("token") || name.ends_with("secret")
        })
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect();
    entries.sort();
    entries
}

/// `extractMcpServerSecrets`: every opaque secret of a resolved server configuration.
pub fn extract_server_secrets(server: &McpServer) -> Vec<String> {
    let mut values = extract_env_secrets(&server.env);
    values.extend(extract_header_secrets(&server.headers));
    values.extend(extract_args_secrets(&server.args));
    values.extend(server.oauth_client_secret.clone().filter(|secret| !secret.is_empty()));
    values.extend(server.url.as_deref().and_then(|url| extract_endpoint_secrets(url).ok()).unwrap_or_default());
    values
}

/// The groups each server id owns and when each was last registered, so a disconnect clears what
/// it closes and nothing a new connection registered since.
static GROUPS: LazyLock<Mutex<BTreeMap<String, BTreeMap<String, u64>>>> = LazyLock::new(Mutex::default);

fn track(server_id: &str, group: &str) {
    let mut groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
    static REGISTRATION: AtomicU64 = AtomicU64::new(1);
    let registration = REGISTRATION.fetch_add(1, Ordering::Relaxed);
    groups.entry(server_id.to_owned()).or_default().insert(group.to_owned(), registration);
}

/// `registerLiveMcpServerSecrets`: replace what the live connection of this server registered.
pub fn register_live_mcp_server_secrets(server: &McpServer) {
    let group = format!("mcp:{}", server.id);
    track(&server.id, &group);
    replace_secret_group(&group, extract_server_secrets(server));
}

/// `replaceMcpServerOAuthSecrets`: the tokens a sign-in or refresh just produced.
pub fn replace_mcp_server_oauth_secrets(server_id: &str, tokens: &Value) {
    let Some(tokens) = tokens.as_object() else { return };
    let group = format!("mcp:{server_id}:oauth");
    track(server_id, &group);
    replace_secret_group(&group, oauth_token_entries(tokens).into_iter().map(|(_, value)| value));
}

/// `clearMcpServerRegisteredSecrets`: drop the live, sign-in and scoped groups of a server.
pub fn clear_mcp_server_registered_secrets(server_id: &str) {
    drop(RetiredMcpServerSecrets::of(server_id));
}

/// The secrets a connection that is closing registered. They stay hidden until this is dropped,
/// because a server can still print or answer with them while it stops (main clears them first).
/// What a new connection registers in the meantime stays.
#[derive(Debug)]
pub struct RetiredMcpServerSecrets {
    server_id: String,
    groups: BTreeMap<String, u64>,
}

impl RetiredMcpServerSecrets {
    /// Everything registered for this server up to now.
    pub fn of(server_id: &str) -> Self {
        let groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner).get(server_id).cloned();
        Self { server_id: server_id.to_owned(), groups: groups.unwrap_or_default() }
    }
}

impl Drop for RetiredMcpServerSecrets {
    fn drop(&mut self) {
        let mut groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(owned) = groups.get_mut(&self.server_id) else { return };
        for (group, registration) in &self.groups {
            if owned.get(group) == Some(registration) {
                owned.remove(group);
                clear_secret_group(group);
            }
        }
        if owned.is_empty() {
            groups.remove(&self.server_id);
        }
    }
}

/// `openMcpServerSecretScope`: the secrets of one disposable connection, removed on drop.
#[derive(Debug)]
pub struct McpServerSecretScope {
    server_id: String,
    group: String,
}

impl McpServerSecretScope {
    /// A scope of its own for one connection to `server_id`.
    pub fn open(server_id: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let group = format!("mcp:{server_id}:scope:{}", NEXT.fetch_add(1, Ordering::Relaxed));
        track(server_id, &group);
        Self { server_id: server_id.to_owned(), group }
    }

    /// Register the resolved server this connection is about to use.
    pub fn replace(&self, server: &McpServer) -> Result<(), String> {
        if server.id != self.server_id {
            return Err("MCP secret scope does not match its server id.".to_owned());
        }
        track(&self.server_id, &self.group);
        replace_secret_group(&self.group, extract_server_secrets(server));
        Ok(())
    }

    /// Register the tokens this connection signed in with or refreshed, in place of its last ones.
    pub fn replace_tokens(&self, tokens: &Value) {
        let Some(tokens) = tokens.as_object() else { return };
        let group = self.token_group();
        track(&self.server_id, &group);
        replace_secret_group(&group, oauth_token_entries(tokens).into_iter().map(|(_, value)| value));
    }

    fn token_group(&self) -> String {
        format!("{}:oauth", self.group)
    }
}

impl Drop for McpServerSecretScope {
    fn drop(&mut self) {
        let token_group = self.token_group();
        clear_secret_group(&self.group);
        clear_secret_group(&token_group);
        let mut groups = GROUPS.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(owned) = groups.get_mut(&self.server_id) {
            owned.remove(&self.group);
            owned.remove(&token_group);
            if owned.is_empty() {
                groups.remove(&self.server_id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use aiden_shared::redaction::redact_diagnostic_text;

    use super::*;

    // rust-only: main clears the group before the server has stopped.
    #[test]
    fn secrets_stay_hidden_until_the_connection_has_closed() {
        let server_id = "retired-secrets-test";
        let tokens =
            |value: &str| aiden_json::parse(&format!(r#"{{"access_token":"{value}"}}"#)).unwrap_or(Value::Null);
        replace_mcp_server_oauth_secrets(server_id, &tokens("q7Zp0xW3vN8mT2"));
        let retired = RetiredMcpServerSecrets::of(server_id);
        assert_eq!(redact_diagnostic_text("bye q7Zp0xW3vN8mT2"), "bye [redacted]");
        drop(retired);
        assert_eq!(redact_diagnostic_text("bye q7Zp0xW3vN8mT2"), "bye q7Zp0xW3vN8mT2");

        // A connection that opened in the meantime keeps what it registered.
        replace_mcp_server_oauth_secrets(server_id, &tokens("q7Zp0xW3vN8mT2"));
        let retired = RetiredMcpServerSecrets::of(server_id);
        replace_mcp_server_oauth_secrets(server_id, &tokens("k4Rt9yB6cL1sH5"));
        drop(retired);
        assert_eq!(redact_diagnostic_text("hi k4Rt9yB6cL1sH5"), "hi [redacted]");
        clear_mcp_server_registered_secrets(server_id);
        assert_eq!(redact_diagnostic_text("hi k4Rt9yB6cL1sH5"), "hi k4Rt9yB6cL1sH5");
    }
}

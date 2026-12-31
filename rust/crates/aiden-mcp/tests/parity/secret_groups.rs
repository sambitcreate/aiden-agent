//! rust-only: newer main's `mcp-secret-groups.test.ts` and the extractor cases of
//! `subagent-mcp-credential-core.test.ts` (#1149).
//!
//! The registry is process-wide and these tests run in parallel, so each uses its own server id
//! and its own secret values.
//!
//! port-of: main/services/subagents/subagent-mcp-credential-core.test.ts

use std::collections::BTreeMap;

use aiden_json::{Value, json};
use aiden_mcp::secret_groups::{
    McpServerSecretScope, clear_mcp_server_registered_secrets, extract_args_secrets, extract_endpoint_secrets,
    extract_env_secrets, extract_header_secrets, extract_server_secrets, oauth_token_entries,
    register_live_mcp_server_secrets, replace_mcp_server_oauth_secrets,
};
use aiden_mcp::server::McpServer;
use aiden_shared::redaction::{clear_secret_group, redact_model_text, replace_secret_group};
use base64::Engine as _;

fn server_with_key(id: &str, key: &str) -> McpServer {
    McpServer::from_value(&json!({ "id": id, "transport": "http", "headers": { "X-Api-Key": key } }))
}

fn hidden(secret: &str) -> bool {
    !redact_model_text(&format!("echo {secret}")).contains(secret)
}

// rust-only: main's "a status draft scope never replaces or un-redacts a live server's registered secrets"
#[test]
fn a_status_draft_scope_never_replaces_or_un_redacts_a_live_servers_registered_secrets() {
    let id = "test-mcp-secret-groups-draft";
    let (live, draft, oauth) =
        ("live-opaque-mcp-secret-1111", "draft-opaque-mcp-secret-2222", "oauth-opaque-token-3333");
    register_live_mcp_server_secrets(&server_with_key(id, live));
    replace_mcp_server_oauth_secrets(id, &json!({ "access_token": oauth }));
    assert!(hidden(live) && hidden(oauth));

    // Settings "test" registers a different token in a disposable scope.
    let scope = McpServerSecretScope::open(id);
    scope.replace(&server_with_key(id, draft)).unwrap();
    assert!(hidden(live) && hidden(draft));
    drop(scope);
    assert!(hidden(live) && hidden(oauth));
    assert!(!hidden(draft));

    clear_mcp_server_registered_secrets(id);
    assert!(!hidden(live) && !hidden(oauth));
}

// rust-only: main's "disconnect cleanup also drops an unreleased scope group" asserts the opposite
// (mcp-secret-groups.ts clears every scope of the server), which unmasks a connection that is still
// open (.orch/ELECTRON-DEFECTS.md).
#[test]
fn a_disconnect_leaves_the_secrets_of_another_open_connection() {
    let id = "test-mcp-secret-groups-clear";
    let draft = "unreleased-opaque-mcp-secret-4444";
    let scope = McpServerSecretScope::open(id);
    scope.replace(&server_with_key(id, draft)).unwrap();
    scope.replace_tokens(&json!({ "access_token": "scoped-opaque-token-4545" }));
    clear_mcp_server_registered_secrets(id);
    assert!(hidden(draft) && hidden("scoped-opaque-token-4545"));
    drop(scope);
    assert!(!hidden(draft) && !hidden("scoped-opaque-token-4545"));
}

// rust-only: main's extractors leave all of these out (.orch/ELECTRON-DEFECTS.md)
#[test]
fn secrets_in_common_connector_settings_are_found() {
    let args = |args: &[&str]| extract_args_secrets(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>());
    let has = |found: Vec<String>, secret: &str| assert!(found.iter().any(|value| value == secret), "{found:?}");
    has(args(&["mcp-remote", "https://h/mcp", "--header", "Authorization: Bearer q7Zp0xW3vN8"]), "q7Zp0xW3vN8");
    has(args(&["--header=Authorization: ApiKey q7Zp0xW3vN8"]), "q7Zp0xW3vN8");
    has(args(&["-H", "X-Api-Key: q7Zp0xW3vN8"]), "q7Zp0xW3vN8");
    has(args(&["postgres://app:q7Zp0xW3@db/x"]), "q7Zp0xW3");
    has(args(&["--url=https://h/mcp?api_key=q7Zp0xW3"]), "q7Zp0xW3");
    assert!(args(&["--header", "Accept: text/plain", "https://h/mcp?format=json"]).is_empty());

    let env = |name: &str, value: &str| extract_env_secrets(&[(name.to_owned(), value.to_owned())].into());
    has(env("DATABASE_URL", "postgres://app:q7Zp0xW3@db/x"), "q7Zp0xW3");
    has(env("REDIS_URL", "redis://:q7Zp0xW3@cache"), "q7Zp0xW3");
    for name in ["SENTRY_DSN", "DB_PASS", "PGPASS", "PGPASSWORD", "SLACK_WEBHOOK"] {
        has(env(name, "q7Zp0xW3vN8"), "q7Zp0xW3vN8");
    }
    assert!(env("API_URL", "https://h/mcp").is_empty() && env("HOME", "/Users/bob").is_empty());

    let header = [("Authorization".to_owned(), "ApiKey q7Zp0xW3vN8".to_owned())].into();
    has(extract_header_secrets(&header), "q7Zp0xW3vN8");
}

/// A scope belongs to one server: it refuses to register another server's configuration.
#[test]
fn a_scope_refuses_another_servers_configuration() {
    let other = "another-server-opaque-secret-5150";
    let scope = McpServerSecretScope::open("test-mcp-secret-groups-owner");
    assert!(scope.replace(&server_with_key("test-mcp-secret-groups-other", other)).is_err());
    assert!(!hidden(other));
}

/// Rotation: the group holds only the newest tokens, so a retired token no longer matches.
#[test]
fn rotated_oauth_tokens_replace_the_retired_ones() {
    let id = "test-mcp-secret-groups-rotation";
    let (old, new) = ("retired-opaque-token-6161", "rotated-opaque-token-6262");
    replace_mcp_server_oauth_secrets(id, &json!({ "access_token": old }));
    assert!(hidden(old));
    replace_mcp_server_oauth_secrets(id, &json!({ "access_token": new }));
    assert!(hidden(new) && !hidden(old));
    clear_mcp_server_registered_secrets(id);
}

/// ts: extractMcpServerSecrets extracts secret env vars, headers, URL credentials, and OAuth tokens while excluding OS profile vars
#[test]
fn server_secrets_come_from_env_headers_urls_and_oauth_tokens_but_not_os_profile_vars() {
    let env = McpServer::from_value(&json!({ "id": "env", "transport": "stdio", "env": {
        "HOME": "/Users/alice", "PATH": "/usr/bin:/bin", "USER": "alice", "SHELL": "/bin/zsh", "LOG_LEVEL": "debug",
        "LINEAR_API_KEY": "opaque-linear-key-1234", "CUSTOM_AUTH_TOKEN": "opaque-auth-token-5678",
    } }))
    .env;
    let mut extracted = extract_env_secrets(&env);
    extracted.sort();
    assert_eq!(extracted, ["opaque-auth-token-5678", "opaque-linear-key-1234"]);

    let secrets = extract_server_secrets(&McpServer::from_value(&json!({
        "id": "extract", "transport": "http",
        "env": { "HOME": "/Users/alice", "SERVICE_SECRET": "opaque-env-secret-9999" },
        "headers": {
            "Accept": "application/json", "Content-Type": "application/json",
            "Authorization": "Bearer opaque-bearer-secret-1111", "X-Custom-Key": "opaque-header-secret-2222",
        },
        "url": "https://svc:urlpass@mcp.example.com/v1?api_key=urlkey3333&version=2",
    })));
    for wanted in [
        "opaque-env-secret-9999",
        "Bearer opaque-bearer-secret-1111",
        "opaque-bearer-secret-1111",
        "opaque-header-secret-2222",
        "urlpass",
        "urlkey3333",
    ] {
        assert!(secrets.iter().any(|secret| secret == wanted), "{wanted} missing");
    }
    for public in ["/Users/alice", "application/json", "2"] {
        assert!(secrets.iter().all(|secret| secret != public), "{public} registered");
    }

    let tokens = json!({
        "access_token": "oauth-access-4444", "refresh_token": "oauth-refresh-5555", "token_type": "Bearer", "scope": "read",
    });
    let values: Vec<String> =
        oauth_token_entries(tokens.as_object().unwrap()).into_iter().map(|(_, value)| value).collect();
    assert_eq!(values, ["oauth-access-4444", "oauth-refresh-5555"]);
}

/// ts: only secret-intent MCP config values register so ordinary prose stays intact
#[test]
fn only_secret_intent_config_values_register_so_ordinary_prose_stays_intact() {
    let config: Value = json!({
        "id": "intent", "transport": "http",
        "env": {
            "AUTH_MODE": "production", "SESSION_TIMEOUT": "36000000", "ALLOWED_PATHS": "/Users/alice/private-path",
            "GLOB_PATTERN": "**/*.ts", "LINEAR_API_KEY": "linear-opaque-key-1234",
        },
        "headers": {
            "X-Api-Version": "2024-01", "anthropic-version": "2023-06-01", "X-Client-Mode": "automatically",
            "Authorization": "Bearer opaque-bearer-secret-5678", "X-Api-Key": "opaque-header-key-9012",
        },
        "url": "https://mcp.example.test/mcp?tenant=prod&api_key=opaque-url-key-3456&format=json",
        "args": [
            "--token=opaque-arg-token-7890", "--api-key", "opaque-arg-key-2345", "--mode", "production",
            "SERVICE_SECRET=opaque-env-arg-secret-4321", "--env=INNER_TOKEN=opaque-nested-arg-secret-1122",
        ],
        "oauthClientSecret": "opaque-oauth-client-secret-6789",
    });
    replace_secret_group("test:mcp-secret-intent-registry", extract_server_secrets(&McpServer::from_value(&config)));

    let prose = "production works automatically in oauth mode with 2024-01 2023-06-01 36000000 \
                 /Users/alice/private-path /usr/bin prod";
    assert_eq!(redact_model_text(prose), prose);
    for secret in [
        "linear-opaque-key-1234",
        "opaque-bearer-secret-5678",
        "opaque-header-key-9012",
        "opaque-url-key-3456",
        "opaque-arg-token-7890",
        "opaque-arg-key-2345",
        "opaque-env-arg-secret-4321",
        "opaque-nested-arg-secret-1122",
        "opaque-oauth-client-secret-6789",
    ] {
        let redacted = redact_model_text(&format!("echo {secret}"));
        assert!(!redacted.contains(secret) && redacted.contains("[REDACTED]"), "{secret}: {redacted}");
    }
    for secret in ["linear-opaque-key-1234", "opaque-arg-token-7890"] {
        let encoded = base64::engine::general_purpose::STANDARD.encode(secret);
        assert!(!redact_model_text(&format!("b64 {encoded}")).contains(&encoded));
    }
    clear_secret_group("test:mcp-secret-intent-registry");
}

const SECRET: &str = "q7Zp0xW3vN8mT2q7Zp0x";

fn setting(name: &str, value: &str) -> BTreeMap<String, String> {
    BTreeMap::from([(name.to_owned(), value.to_owned())])
}

// rust-only: main registers only names of its own list, and no credential inside JSON, a connection string,
// a path or a cookie (.orch/ELECTRON-DEFECTS.md).
#[test]
fn every_credential_of_a_connectors_settings_is_registered() {
    let mut missed = Vec::new();
    for name in [
        "GITHUB_PERSONAL_ACCESS_TOKEN",
        "OPENAI_API_KEY",
        "MYSQL_PWD",
        "PGPASSWORD",
        "NGROK_AUTHTOKEN",
        "NPM_ACCESSTOKEN",
        "DBPASSWORD",
        "MONGO_CREDS",
        "APIKEY",
        "X_CLIENTSECRET",
        "AZURE_STORAGE_CONNECTION_STRING",
        "BOT_PASSCODE",
        "API_KEY_2",
        "SECRET_KEY_BASE",
        "apiKey",
        "dbPassword",
        "LINEAR_API_KEY",
    ] {
        if !extract_env_secrets(&setting(name, SECRET)).iter().any(|value| value == SECRET) {
            missed.push(format!("env {name}"));
        }
    }
    for (name, value) in [
        (
            "OPENAPI_MCP_HEADERS",
            format!("{{\"Authorization\": \"Bearer {SECRET}\", \"Notion-Version\": \"2022-06-28\"}}"),
        ),
        ("MCP_CONFIG", format!("{{\"apiKey\":\"{SECRET}\"}}")),
        ("AZURE_STORAGE_CONNECTION_STRING", format!("AccountName=acme;AccountKey={SECRET};EndpointSuffix=core")),
        ("DATABASE_URL", format!("postgres://app:{SECRET}@db/x")),
        ("DATABASE_DSN", format!("app:{SECRET}@tcp(db:3306)/x")),
        ("DB", format!("host=db user=app password={SECRET}")),
        // The setup that mcp-remote documents: `--header Authorization:${AUTH_HEADER}`.
        ("AUTH_HEADER", format!("Bearer {SECRET}")),
        ("MCP_AUTH_HEADER", format!("Bearer {SECRET}")),
        ("AUTHORIZATION_HEADER", format!("Bearer {SECRET}")),
        ("API_KEY_HEADER", SECRET.to_owned()),
        ("API_KEY_HEADER", format!("X-Api-Key: {SECRET}")),
        ("HEADERS", format!("Authorization: Bearer {SECRET}")),
        ("HEADERS", format!("Accept: text/html, Authorization: Bearer {SECRET}")),
        ("CUSTOM_HEADERS", format!("Authorization=Bearer {SECRET}")),
        ("CONFIG_YAML", format!("url: https://h.example\ntoken: {SECRET}\n")),
        ("SERVERS", format!("[{{\"token\":\"{SECRET}\"}}]")),
        ("BASIC_AUTH", format!("bob:{SECRET}")),
        ("API_CREDENTIALS", format!("bob:{SECRET}")),
        ("GITHUB_AUTH", format!("token {SECRET}")),
        ("TOKENS", format!("{SECRET},other-1234")),
    ] {
        if !extract_env_secrets(&setting(name, &value)).iter().any(|value| value == SECRET) {
            missed.push(format!("env {name}={value}"));
        }
    }
    for name in ["Authorization", "X-Api-Key", "PRIVATE-TOKEN", "X-Figma-Token", "Ocp-Apim-Subscription-Key", "Cookie"]
    {
        if !extract_header_secrets(&setting(name, SECRET)).iter().any(|value| value == SECRET) {
            missed.push(format!("header {name}"));
        }
    }
    for value in [format!("Bearer {SECRET}"), format!("Token {SECRET}"), format!("Token token=\"{SECRET}\"")] {
        if !extract_header_secrets(&setting("Authorization", &value)).iter().any(|value| value == SECRET) {
            missed.push(format!("header Authorization: {value}"));
        }
    }
    let cookie = format!("theme=dark; sid={SECRET}");
    if !extract_header_secrets(&setting("Cookie", &cookie)).iter().any(|value| value == SECRET) {
        missed.push(format!("header Cookie: {cookie}"));
    }
    for args in [
        vec![format!("--api-key={SECRET}")],
        vec!["--api-key".into(), SECRET.into()],
        vec!["--header".into(), format!("Authorization: Bearer {SECRET}")],
        vec!["--header".into(), format!("Authorization:Bearer {SECRET}")],
        vec![format!("--header=X-Api-Key: {SECRET}")],
        vec!["-e".into(), format!("GITHUB_TOKEN={SECRET}")],
        vec![format!("postgres://app:{SECRET}@db/x")],
        vec![format!("--dsn=postgres://app:{SECRET}@db/x")],
        vec![format!("https://h/mcp?api_key={SECRET}")],
        vec!["--user".into(), format!("bob:{SECRET}")],
        vec!["--headers".into(), format!("{{\"Authorization\": \"Bearer {SECRET}\"}}")],
        vec!["--config".into(), format!("{{\"apiKey\":\"{SECRET}\"}}")],
        vec!["-c".into(), format!("API_KEY={SECRET} exec server")],
        vec!["--headers".into(), format!("Authorization: Bearer {SECRET}")],
        vec!["-e".into(), format!("AUTH_HEADER=Bearer {SECRET}")],
        vec!["sh".into(), "-c".into(), format!("curl -H 'Authorization: Bearer {SECRET}' https://h")],
        vec!["bash".into(), "-lc".into(), format!("npx y --api-key {SECRET}")],
    ] {
        if !extract_args_secrets(&args).iter().any(|value| value == SECRET) {
            missed.push(format!("args {args:?}"));
        }
    }
    for url in [
        format!("https://bob:{SECRET}@h/mcp"),
        format!("https://h/mcp?apiKey={SECRET}"),
        format!("https://mcp.h.example/api/mcp/s/{SECRET}/mcp"),
        format!("https://h/mcp#token={SECRET}"),
    ] {
        if !extract_endpoint_secrets(&url).unwrap().iter().any(|value| value == SECRET) {
            missed.push(format!("url {url}"));
        }
    }
    assert!(missed.is_empty(), "{} not registered\n{}", missed.len(), missed.join("\n"));
}

/// Settings beside a credential are not registered: every text with such a word would lose it.
#[test]
fn ordinary_settings_are_not_registered() {
    for (name, value) in [
        ("AUTH_MODE", "production-mode-1"),
        ("SESSION_TIMEOUT", "36000000"),
        ("API_URL", "https://h.example/api/v1/projects/12345678"),
        ("OPTIONS", "{\"theme\": \"dark-theme-2\", \"maxTokens\": 4096, \"list\": [\"a\", 1]}"),
        ("DB", "host=db.example user=app port=5432"),
        // The name of a header, and a scheme alone.
        ("AUTH_HEADER", "Authorization"),
        ("API_KEY_HEADER", "x-api-key"),
        ("HEADERS", "Accept: text/html, X-Mode: production-1"),
        ("CUSTOM_HEADERS", "Authorization=Bearer"),
        ("CONFIG_YAML", "url: https://h.example\ntokenTimeout: 30000000\n"),
    ] {
        assert_eq!(extract_env_secrets(&setting(name, value)), Vec::<String>::new(), "{name}");
    }
    for name in ["X-Api-Version", "Accept", "X-Client-Mode"] {
        assert_eq!(extract_header_secrets(&setting(name, "2024-01-automatic")), Vec::<String>::new(), "{name}");
    }
    for url in [
        "https://h.example/v1/projects/my-long-project-name-2024/mcp",
        "https://h.example/0123abcd-0123-0123-0123-0123456789ab/mcp?tenant=acme&format=json#section=2",
    ] {
        assert_eq!(extract_endpoint_secrets(url).unwrap(), Vec::<String>::new(), "{url}");
    }
    let args = ["--user", "1000:1000", "--mode", "production", "--port=8080", "server.js", "--config", "{\"port\": 1}"];
    let found = extract_args_secrets(&args.map(str::to_owned));
    assert!(found.iter().all(|value| value == "1000"), "{found:?}");
    let shell = extract_args_secrets(&["sh", "-c", "exec node server.js --mode production-1"].map(str::to_owned));
    assert_eq!(shell, Vec::<String>::new());
    let cookie = extract_header_secrets(&setting("Cookie", "theme=dark; sid=q7Zp0xW3vN8"));
    assert!(!cookie.iter().any(|value| value == "dark"), "{cookie:?}");
}

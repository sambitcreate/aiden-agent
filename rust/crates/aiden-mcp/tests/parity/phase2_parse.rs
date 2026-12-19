//! port-of: main/handlers/phase2-parse.test.ts
//!
//! The MCP server half; the skill half is in `aiden-config`.

use aiden_json::{Value, json};
use aiden_mcp::server::{McpServer, McpTransport, parse_mcp_server};

fn parse(value: Value) -> McpServer {
    parse_mcp_server(&value).unwrap_or_else(|error| panic!("{value:?}: {error}"))
}

fn refusal(value: Value) -> String {
    match parse_mcp_server(&value) {
        Ok(server) => panic!("{value:?} was accepted as {server:?}"),
        Err(error) => error,
    }
}

/// `base` with `change`'s fields over it.
fn with(base: &Value, change: &Value) -> Value {
    let mut record = base.as_object().unwrap().clone();
    for (key, value) in change.as_object().unwrap() {
        record.insert(key.clone(), value.clone());
    }
    Value::Object(record)
}

/// ts: parseMcpServer parses a stdio server with command/args/env
#[test]
fn parse_mcp_server_parses_a_stdio_server_with_command_args_env() {
    let server = parse(json!({
        "id": "fs",
        "name": "Filesystem",
        "transport": "stdio",
        "command": "npx",
        "args": ["-y", "@mcp/fs", "/tmp", 123],
        "env": { "NODE_ENV": "production", "BAD": 42 }
    }));
    assert_eq!(server.transport, McpTransport::Stdio);
    assert_eq!(server.command.as_deref(), Some("npx"));
    assert_eq!(server.args, ["-y", "@mcp/fs", "/tmp"]);
    assert_eq!(server.env.into_iter().collect::<Vec<_>>(), [("NODE_ENV".to_owned(), "production".to_owned())]);
    assert_eq!(server.url, None);
    assert!(server.enabled);
}

/// ts: parseMcpServer parses http, rejects retired SSE, and defaults unknown transport to stdio
#[test]
fn parse_mcp_server_parses_http_rejects_retired_sse_and_defaults_unknown_transport_to_stdio() {
    assert_eq!(parse(json!({ "id": "a", "name": "A", "transport": "http" })).transport, McpTransport::Http);
    assert!(
        refusal(json!({ "id": "b", "name": "B", "transport": "sse" }))
            .contains("SSE MCP servers are no longer supported")
    );
    assert_eq!(parse(json!({ "id": "c", "name": "C", "transport": "weird" })).transport, McpTransport::Stdio);
    assert_eq!(parse(json!({ "id": "d", "name": "D" })).transport, McpTransport::Stdio);
}

/// ts: parseMcpServer parses url + headers for remote servers
#[test]
fn parse_mcp_server_parses_url_and_headers_for_remote_servers() {
    let server = parse(json!({
        "id": "api",
        "name": "API",
        "transport": "http",
        "url": "https://example.com/mcp",
        "headers": { "Authorization": "Bearer x", "BAD": null },
        "oauth": true,
        "enabled": false
    }));
    assert_eq!(server.url.as_deref(), Some("https://example.com/mcp"));
    assert_eq!(server.headers.into_iter().collect::<Vec<_>>(), [("Authorization".to_owned(), "Bearer x".to_owned())]);
    assert!(server.oauth);
    assert!(!server.enabled);
}

/// ts: parseMcpServer rejects non-object payloads and missing required fields
#[test]
fn parse_mcp_server_rejects_non_object_payloads_and_missing_required_fields() {
    assert!(refusal(Value::Null).contains("Invalid MCP server payload"));
    assert!(refusal(json!("hi")).contains("Invalid MCP server payload"));
    assert!(refusal(json!({})).contains("Expected non-empty string for \"id\""));
    assert!(refusal(json!({ "id": "x" })).contains("Expected non-empty string for \"name\""));
    assert!(refusal(json!({ "id": "x".repeat(257), "name": "Too long" })).contains("at most 256 characters"));
    assert!(refusal(json!({ "id": " \t ", "name": "Whitespace" })).contains("Expected non-empty string for \"id\""));
}

/// ts: parseMcpServer returns undefined env/headers/args when empty or absent
#[test]
fn parse_mcp_server_leaves_env_headers_and_args_out_when_empty_or_absent() {
    let server = parse(json!({ "id": "x", "name": "X", "transport": "stdio", "args": [], "env": {}, "headers": {} }));
    // What is saved is the record, so the empty collections must not appear in it.
    let saved = server.to_value();
    for key in ["args", "env", "headers"] {
        assert_eq!(saved.get(key), None, "{key}");
    }
}

/// ts: parseMcpServer passes through presetId only when it is a non-empty string
#[test]
fn parse_mcp_server_passes_through_preset_id_only_when_it_is_a_non_empty_string() {
    let preset = |value: Value| parse(value).preset_id;
    assert_eq!(preset(json!({ "id": "a", "name": "A", "presetId": "composio" })).as_deref(), Some("composio"));
    assert_eq!(preset(json!({ "id": "b", "name": "B" })), None);
    assert_eq!(preset(json!({ "id": "c", "name": "C", "presetId": "" })), None);
    assert_eq!(preset(json!({ "id": "d", "name": "D", "presetId": 42 })), None);
}

/// ts: MCP metadata overrides require explicit remote OAuth and reject unsafe addresses
#[test]
fn mcp_metadata_overrides_require_explicit_remote_oauth_and_reject_unsafe_addresses() {
    let server = json!({ "id": "custom", "name": "Custom", "transport": "http", "oauth": true });
    let saved = |url: &str| parse(with(&server, &json!({ "authServerMetadataUrl": url }))).auth_server_metadata_url;
    assert_eq!(saved("https://IDP.test/metadata").as_deref(), Some("https://idp.test/metadata"));
    for url in [
        json!("http://remote.test/meta"),
        json!("https://user:secret@idp.test/meta"),
        json!("https://idp.test/meta#fragment"),
        json!("file:///tmp/meta"),
        json!(format!("https://idp.test/{}", "x".repeat(2048))),
        json!(42),
        json!(""),
    ] {
        let error = refusal(with(&server, &json!({ "authServerMetadataUrl": url })));
        assert!(error.contains("OAuth metadata"), "{error}");
    }
    let server = with(&server, &json!({ "authServerMetadataUrl": "https://idp.test/meta" }));
    for change in [json!({ "oauth": false }), json!({ "transport": "stdio" }), json!({ "presetId": "figma" })] {
        assert!(refusal(with(&server, &change)).contains("OAuth metadata"), "{change:?}");
    }
    assert_eq!(saved("http://127.0.0.1:3000/metadata").as_deref(), Some("http://127.0.0.1:3000/metadata"));
}

/// ts: custom MCP descriptions are bounded and preserved
#[test]
fn custom_mcp_descriptions_are_bounded_and_preserved() {
    let server = json!({ "id": "custom", "name": "Custom", "transport": "http", "oauth": true });
    let described = parse(with(&server, &json!({ "description": "Search our documents" })));
    assert_eq!(described.description.as_deref(), Some("Search our documents"));
    assert!(refusal(with(&server, &json!({ "description": "x".repeat(1025) }))).contains("description"));
    assert!(refusal(with(&server, &json!({ "description": 7 }))).contains("description"));
}

/// ts: OAuth client name overrides are gone: registrations always use the catalog's name
#[test]
fn oauth_client_name_overrides_are_gone() {
    let server = json!({
        "id": "custom", "name": "Custom", "transport": "http", "oauth": true, "oauthClientName": "Codex"
    });
    assert_eq!(parse(server).to_value().get("oauthClientName"), None);
}

/// ts: a pre-registered OAuth client needs a custom remote OAuth server and bounded values
#[test]
fn a_pre_registered_oauth_client_needs_a_custom_remote_oauth_server_and_bounded_values() {
    let server = json!({ "id": "custom", "name": "Custom", "transport": "http", "url": "https://tools.test/mcp", "oauth": true });
    let parsed = parse(with(&server, &json!({ "oauthClientId": "slack-app-123", "oauthClientSecret": "s3cr3t" })));
    assert_eq!(parsed.oauth_client_id.as_deref(), Some("slack-app-123"));
    assert_eq!(parsed.oauth_client_secret.as_deref(), Some("s3cr3t"));
    let public = parse(with(&server, &json!({ "oauthClientId": "public-client" })));
    assert_eq!(public.oauth_client_secret, None, "a public client has no secret");
    let custom = "custom remote server with OAuth";
    for (change, message) in [
        (json!({ "oauthClientSecret": "orphan" }), "client ID"),
        (json!({ "oauthClientId": " padded" }), "client ID"),
        (json!({ "oauthClientId": "x".repeat(257) }), "client ID"),
        (json!({ "oauthClientId": "id\nnext" }), "client ID"),
        (json!({ "oauthClientId": "id", "oauthClientSecret": "" }), "client secret"),
        (json!({ "oauthClientId": "id", "oauthClientSecret": "x".repeat(4097) }), "client secret"),
        (json!({ "oauthClientId": "id", "oauth": false }), custom),
        (json!({ "oauthClientId": "id", "transport": "stdio", "command": "npx" }), custom),
        (json!({ "oauthClientId": "id", "presetId": "linear" }), custom),
    ] {
        let error = refusal(with(&server, &change));
        assert!(error.contains(message), "{change:?}: {error}");
    }
}

/// ts: MCP provider references require HTTPS HTTP and cannot mix credential sources
#[test]
fn mcp_provider_references_require_https_http_and_cannot_mix_credential_sources() {
    let input = json!({
        "id": "custom", "name": "Custom", "enabled": true, "transport": "http", "url": "https://tools.test/mcp",
        "authProvider": "openai"
    });
    assert_eq!(parse(input.clone()).auth_provider.as_deref(), Some("openai"));
    for change in [
        json!({ "transport": "stdio" }),
        json!({ "url": "http://localhost/mcp" }),
        json!({ "oauth": true }),
        json!({ "headers": { "Authorization": "secret" } }),
        json!({ "presetId": "figma" }),
        json!({ "authProvider": "../secret" }),
        json!({ "authProvider": 1 }),
    ] {
        let error = refusal(with(&input, &change));
        assert!(["authentication", "provider", "OAuth"].iter().any(|word| error.contains(word)), "{change:?}: {error}");
    }
}

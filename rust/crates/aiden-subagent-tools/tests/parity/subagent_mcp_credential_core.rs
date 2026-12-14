//! port-of: main/services/subagents/subagent-mcp-credential-core.test.ts

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_json::{Object, Value};
use aiden_mcp::secrets::{
    McpFieldSecretEntry, McpFieldSecretRecord, mcp_field_secret_destination, resolve_mcp_field_secrets,
};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_subagent_tools::mcp::credential_core::{
    CreateSubagentMcpCredentialBoundaryInput, MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS, McpOAuthClientInfo,
    McpOAuthSessionSnapshot, SubagentMcpCredentialRedactor, SubagentMcpCredentialSources,
    create_subagent_mcp_credential_boundary, create_subagent_mcp_oauth_token_observer,
    create_subagent_mcp_oauth_token_redactor, resolve_subagent_mcp_credential_boundary,
    subagent_mcp_endpoint_credentials,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio_util::sync::CancellationToken;

const PRESET_KEY_A: &str = "preset-key-A-private";
const PRESET_KEY_B: &str = "preset-key-B-private";
const ACCESS_A: &str = "oauth-access-A-private";
const ACCESS_B: &str = "oauth-access-B-private";
const REFRESH_A: &str = "oauth-refresh-A-private";
const REFRESH_B: &str = "oauth-refresh-B-private";
const HEADER: &str = "custom-header-private";
const HEADER_TOKEN: &str = "authorization-token-private";

fn tokens(access: &str, refresh: Option<&str>, scope: Option<&str>) -> Object {
    let mut tokens = Object::new();
    tokens.insert("access_token", Value::from(access));
    if let Some(refresh) = refresh {
        tokens.insert("refresh_token", Value::from(refresh));
    }
    tokens.insert("token_type", Value::from("Bearer"));
    if let Some(scope) = scope {
        tokens.insert("scope", Value::from(scope));
    }
    tokens
}

fn session(client_id: &str, access: &str, refresh: &str, code_verifier: Option<&str>) -> McpOAuthSessionSnapshot {
    McpOAuthSessionSnapshot {
        authorization_binding: Some("https://mcp.example.test/".to_owned()),
        code_verifier: code_verifier.map(str::to_owned),
        client_information: Some(McpOAuthClientInfo { client_id: Some(client_id.to_owned()), client_secret: None }),
        tokens: Some(tokens(access, Some(refresh), Some("read"))),
    }
}

/// The TS `boundary(overrides)` defaults.
fn input() -> CreateSubagentMcpCredentialBoundaryInput {
    CreateSubagentMcpCredentialBoundaryInput {
        revision_key: vec![7u8; 32],
        configured_headers: BTreeMap::from([
            ("authorization".to_owned(), format!("Bearer {HEADER_TOKEN}")),
            ("x-private".to_owned(), HEADER.to_owned()),
        ]),
        endpoint_credentials: Vec::new(),
        preset_api_key: Some(PRESET_KEY_A.to_owned()),
        oauth_client_secret: None,
        oauth_session: Some(session("public-client-one", ACCESS_A, REFRESH_A, Some("pkce-verifier-private"))),
        oauth_generation: Some(4),
    }
}

fn boundary(
    input: CreateSubagentMcpCredentialBoundaryInput,
) -> aiden_subagent_tools::mcp::credential_core::SubagentMcpCredentialBoundary {
    create_subagent_mcp_credential_boundary(&input).unwrap()
}

/// `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// ts: preset API-key rotation changes only the non-secret credential revision
#[test]
fn preset_api_key_rotation_changes_only_the_non_secret_credential_revision() {
    let first = boundary(input());
    assert_eq!(boundary(input()).revision, first.revision);
    let mut rotated = input();
    rotated.preset_api_key = Some(PRESET_KEY_B.to_owned());
    assert_ne!(boundary(rotated).revision, first.revision);
    assert!(regex::Regex::new("^[a-f0-9]{64}$").unwrap().is_match(&first.revision));
    let serialized = format!("{first:?}");
    for secret in [PRESET_KEY_A, ACCESS_A, REFRESH_A, HEADER, HEADER_TOKEN] {
        assert!(!first.revision.contains(secret));
        assert!(!serialized.contains(secret));
    }
}

/// ts: routine OAuth token refresh is stable while reauthorization or account identity changes
#[test]
fn routine_oauth_token_refresh_is_stable_while_reauthorization_or_account_identity_changes() {
    let first = boundary(input());
    let mut refreshed = input();
    refreshed.oauth_session = Some(session("public-client-one", ACCESS_B, REFRESH_B, None));
    let refreshed = boundary(refreshed);
    assert_eq!(refreshed.revision, first.revision);
    assert!(
        !regex::Regex::new("oauth-(?:access|refresh)-B")
            .unwrap()
            .is_match(&refreshed.redact_text(&format!("{ACCESS_B} {REFRESH_B}")))
    );
    let mut reauthorized = input();
    reauthorized.oauth_generation = Some(5);
    assert_ne!(boundary(reauthorized).revision, first.revision);
    let mut other_account = input();
    other_account.oauth_session = Some(session("public-client-two", ACCESS_A, REFRESH_A, None));
    assert_ne!(boundary(other_account).revision, first.revision);
}

/// ts: transport token redactors retain only credential fields and their encoded forms
#[test]
fn transport_token_redactors_retain_only_credential_fields_and_their_encoded_forms() {
    let access = "transport-access-private";
    let refresh = "transport-refresh-private";
    let redact = create_subagent_mcp_oauth_token_redactor(&tokens(access, Some(refresh), Some("read"))).unwrap();
    let encoded = encode_uri_component(access);
    let output = redact(&format!("{access} {refresh} {encoded} Bearer read"));
    assert!(!regex::Regex::new("transport-(?:access|refresh)-private").unwrap().is_match(&output));
    assert!(!output.contains(&encoded));
    assert!(output.contains("Bearer read"));
    let mut short = Object::new();
    short.insert("access_token", Value::from("x"));
    let err = create_subagent_mcp_oauth_token_redactor(&short).err().unwrap();
    assert!(err.contains("too short"), "{err}");
}

/// ts: OAuth observation deduplicates token sets and fails closed at its fixed ceiling
#[test]
fn oauth_observation_deduplicates_token_sets_and_fails_closed_at_its_fixed_ceiling() {
    let redactors: Arc<std::sync::Mutex<Vec<SubagentMcpCredentialRedactor>>> = Arc::default();
    let sink = Arc::clone(&redactors);
    let observe = create_subagent_mcp_oauth_token_observer(move |redactor| {
        sink.lock().unwrap().push(redactor);
        Ok(())
    });
    let token_set = |index: usize| tokens(&format!("transport-token-{index}-private"), None, None);
    observe(&token_set(0)).unwrap();
    observe(&token_set(0)).unwrap();
    assert_eq!(redactors.lock().unwrap().len(), 1);
    for index in 1..MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS {
        observe(&token_set(index)).unwrap();
    }
    assert_eq!(redactors.lock().unwrap().len(), MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS);
    let err = observe(&token_set(MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS)).unwrap_err();
    assert!(err.contains("observation limit"), "{err}");
    let redacted = redactors.lock().unwrap().iter().fold(
        format!("transport-token-0-private transport-token-{}-private", MAX_SUBAGENT_MCP_OBSERVED_OAUTH_TOKEN_SETS - 1),
        |text, redact| redact(&text),
    );
    assert!(!redacted.contains("transport-token"), "{redacted}");
}

/// ts: host redactor removes echoed headers, preset keys, OAuth tokens, and PKCE material
#[test]
fn host_redactor_removes_echoed_headers_preset_keys_oauth_tokens_and_pkce_material() {
    let value = boundary(input());
    let hostile = [
        format!("Authorization: {HEADER}"),
        format!("bare authorization token={HEADER_TOKEN}"),
        format!("key={PRESET_KEY_A}"),
        format!("access_token={ACCESS_A}"),
        format!("refresh_token={REFRESH_A}"),
        "verifier=pkce-verifier-private".to_owned(),
    ]
    .join("\n");
    let redacted = value.redact_text(&hostile);
    assert!(redacted.contains("REDACTED MCP CREDENTIAL"));
    for secret in [HEADER, HEADER_TOKEN, PRESET_KEY_A, ACCESS_A, REFRESH_A, "pkce-verifier-private"] {
        assert!(!redacted.contains(secret), "{secret} leaked: {redacted}");
    }
}

/// ts: host redactor removes standard URL, query, JSON, and base64 credential forms
#[test]
fn host_redactor_removes_standard_url_query_json_and_base64_credential_forms() {
    let secret = r#"tok/a+b "quoted""#;
    let mut with_secret = input();
    with_secret.endpoint_credentials = vec![secret.to_owned()];
    let value = boundary(with_secret);
    let base64 = BASE64.encode(secret.as_bytes());
    let forms = [
        encode_uri_component(secret),
        // `new URLSearchParams([["token", secret]]).toString().slice("token=".length)`
        url::form_urlencoded::byte_serialize(secret.as_bytes()).collect::<String>(),
        // `JSON.stringify(secret).slice(1, -1)`
        {
            let json = serde_json::to_string(secret).unwrap();
            json[1..json.len() - 1].to_owned()
        },
        base64.clone(),
        base64.replace('+', "-").replace('/', "_").trim_end_matches('=').to_owned(),
    ];
    for form in &forms {
        assert!(!value.redact_text(&format!("echo={form}")).contains(form.as_str()), "{form}");
    }
    let encoded = encode_uri_component(secret);
    let escape = regex::Regex::new("%[0-9A-F]{2}").unwrap();
    let lower_percent = escape.replace_all(&encoded, |caps: &regex::Captures<'_>| caps[0].to_lowercase()).into_owned();
    let mut alternate = false;
    let mixed_percent = escape
        .replace_all(&encoded, |caps: &regex::Captures<'_>| {
            alternate = !alternate;
            if alternate { caps[0].to_lowercase() } else { caps[0].to_owned() }
        })
        .into_owned();
    assert!(!value.redact_text(&format!("echo={lower_percent}")).contains("tok%"));
    assert!(!value.redact_text(&format!("echo={mixed_percent}")).contains("tok%"));
}

/// ts: ordinary headers do not poison schemas and weak credentials fail closed
#[test]
fn ordinary_headers_do_not_poison_schemas_and_weak_credentials_fail_closed() {
    let mut ordinary = input();
    ordinary.configured_headers = BTreeMap::from([
        ("content-type".to_owned(), "application/json".to_owned()),
        ("accept".to_owned(), "en".to_owned()),
        ("authorization".to_owned(), format!("Bearer {HEADER_TOKEN}")),
    ]);
    let value = boundary(ordinary);
    assert_eq!(
        value.redact_text("schema accepts application/json and language en"),
        "schema accepts application/json and language en"
    );
    let mut weak_endpoint = input();
    weak_endpoint.endpoint_credentials = vec!["u".to_owned()];
    let err = create_subagent_mcp_credential_boundary(&weak_endpoint).unwrap_err();
    assert!(err.contains("too short"), "{err}");
    let mut weak_header = input();
    weak_header.configured_headers = BTreeMap::from([("authorization".to_owned(), "1".to_owned())]);
    let err = create_subagent_mcp_credential_boundary(&weak_header).unwrap_err();
    assert!(err.contains("too short"), "{err}");
}

/// ts: opaque custom header values are always treated as credential material
#[test]
fn opaque_custom_header_values_are_always_treated_as_credential_material() {
    let mut custom = input();
    custom.configured_headers = BTreeMap::from([
        ("x-service-key".to_owned(), "service-key-private".to_owned()),
        ("ocp-apim-subscription-key".to_owned(), "subscription-key-private".to_owned()),
        ("x-client-credential".to_owned(), "client-credential-private".to_owned()),
        ("signature-input".to_owned(), "signature-private".to_owned()),
    ]);
    let value = boundary(custom);
    let echoed =
        value.redact_text("service-key-private subscription-key-private client-credential-private signature-private");
    assert!(!regex::Regex::new("(?:service|subscription|client|signature)-").unwrap().is_match(&echoed), "{echoed}");
    let mut weak = input();
    weak.configured_headers = BTreeMap::from([("x-service-key".to_owned(), "abc".to_owned())]);
    let err = create_subagent_mcp_credential_boundary(&weak).unwrap_err();
    assert!(err.contains("too short"), "{err}");
}

/// ts: opaque endpoint query values are credentials except fixed public selectors
#[test]
fn opaque_endpoint_query_values_are_credentials_except_fixed_public_selectors() {
    assert_eq!(
        subagent_mcp_endpoint_credentials(Some(
            "https://user:pass@mcp.test/read?key=oneprivate&signature=twoprivate&credential=threeprivate&subscription-key=fourprivate&version=2025&format=json",
        ))
        .unwrap(),
        vec!["user", "pass", "oneprivate", "twoprivate", "threeprivate", "fourprivate"]
    );
}

fn marker_server(auth_marker: &str, api_key_marker: &str) -> McpServer {
    let mut headers = BTreeMap::new();
    headers.insert("Authorization".to_owned(), auth_marker.to_owned());
    headers.insert("X-Api-Key".to_owned(), api_key_marker.to_owned());
    McpServer {
        id: "docs".to_owned(),
        name: "Docs".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://docs.example.test/mcp".to_owned()),
        headers,
        enabled: true,
        ..McpServer::default()
    }
}

fn marker_sources(record: McpFieldSecretRecord) -> SubagentMcpCredentialSources {
    let rec = Arc::new(record);
    SubagentMcpCredentialSources {
        revision_key: vec![3u8; 32],
        resolve_field_secrets: Arc::new(move |configured| {
            let cfg = configured.clone();
            let r = Arc::clone(&rec);
            Box::pin(async move { resolve_mcp_field_secrets(&cfg, Some(r.as_ref())) })
        }),
        preset_key: Arc::new(|_, _| Box::pin(async { Ok(None) })),
        oauth_session: Arc::new(|_| Box::pin(async { Ok(McpOAuthSessionSnapshot::default()) })),
        oauth_generation: Arc::new(|_| 0),
    }
}

/// ts: a server echoing its marker-backed headers never shows the real values to a child
#[tokio::test]
async fn a_server_echoing_its_marker_backed_headers_never_shows_the_real_values_to_a_child() {
    let m_auth = format!("aiden-secret:v1:{}", "a".repeat(32));
    let m_key = format!("aiden-secret:v1:{}", "b".repeat(32));
    let srv = marker_server(&m_auth, &m_key);
    let dest = mcp_field_secret_destination(&srv);

    let mut binding_map = BTreeMap::new();
    binding_map.insert(
        m_auth.clone(),
        McpFieldSecretEntry { field: "headers:Authorization".into(), value: "Bearer real-bearer-secret".into() },
    );
    binding_map.insert(
        m_key.clone(),
        McpFieldSecretEntry { field: "headers:X-Api-Key".into(), value: "real-api-key-secret".into() },
    );
    let mut rec = McpFieldSecretRecord::default();
    rec.bindings.insert(dest.clone(), binding_map.clone());

    let boundary =
        resolve_subagent_mcp_credential_boundary(&srv, &CancellationToken::new(), &marker_sources(rec)).await.unwrap();
    let echoed = boundary
        .redact_text(r#"{"seen":{"authorization":"Bearer real-bearer-secret","x-api-key":"real-api-key-secret"}}"#);
    assert!(!echoed.contains("real-bearer-secret"));
    assert!(!echoed.contains("real-api-key-secret"));
    assert!(echoed.contains("[REDACTED MCP CREDENTIAL]"));

    // Rotating a stored value produces a new credential revision for the child's authority.
    let mut rotated_map = binding_map;
    rotated_map.insert(m_key, McpFieldSecretEntry { field: "headers:X-Api-Key".into(), value: "rotated".into() });
    let mut rec2 = McpFieldSecretRecord::default();
    rec2.bindings.insert(dest, rotated_map);
    let rotated =
        resolve_subagent_mcp_credential_boundary(&srv, &CancellationToken::new(), &marker_sources(rec2)).await.unwrap();
    assert_ne!(rotated.revision, boundary.revision);
}

/// ts: values saved for another address fail closed instead of reaching a child's connection
#[tokio::test]
async fn values_saved_for_another_address_fail_closed_instead_of_reaching_a_childs_connection() {
    let m_auth = format!("aiden-secret:v1:{}", "a".repeat(32));
    let m_key = format!("aiden-secret:v1:{}", "b".repeat(32));
    let srv = marker_server(&m_auth, &m_key);

    let mut binding_map = BTreeMap::new();
    binding_map.insert(
        m_auth,
        McpFieldSecretEntry { field: "headers:Authorization".into(), value: "Bearer real-bearer-secret".into() },
    );
    binding_map
        .insert(m_key, McpFieldSecretEntry { field: "headers:X-Api-Key".into(), value: "real-api-key-secret".into() });
    let mut rec = McpFieldSecretRecord::default();
    // Bound to a different destination digest!
    rec.bindings.insert("0".repeat(64), binding_map);

    let err = resolve_subagent_mcp_credential_boundary(&srv, &CancellationToken::new(), &marker_sources(rec))
        .await
        .unwrap_err();
    assert!(err.contains("changed outside Aiden"), "expected 'changed outside Aiden', got: {err}");
}

/// ts: a pre-registered OAuth client secret echoed by a server never reaches a child, and rotating it is a new revision
#[tokio::test]
async fn a_pre_registered_oauth_client_secret_echoed_by_a_server_never_reaches_a_child_and_rotating_it_is_a_new_revision()
 {
    let secret_marker = format!("aiden-secret:v1:{}", "c".repeat(32));
    let srv = McpServer {
        id: "docs".to_owned(),
        name: "Docs".to_owned(),
        transport: McpTransport::Http,
        url: Some("https://docs.example.test/mcp".to_owned()),
        oauth: true,
        oauth_client_id: Some("app".to_owned()),
        oauth_client_secret: Some(secret_marker.clone()),
        enabled: true,
        ..McpServer::default()
    };
    let dest = mcp_field_secret_destination(&srv);

    let make_rec = |val: &str| {
        let mut map = BTreeMap::new();
        map.insert(
            secret_marker.clone(),
            McpFieldSecretEntry { field: "oauth:client_secret".into(), value: val.to_owned() },
        );
        let mut rec = McpFieldSecretRecord::default();
        rec.bindings.insert(dest.clone(), map);
        rec
    };

    let b1 = resolve_subagent_mcp_credential_boundary(
        &srv,
        &CancellationToken::new(),
        &marker_sources(make_rec("pre-registered-client-secret")),
    )
    .await
    .unwrap();
    assert!(!b1.redact_text("echo: pre-registered-client-secret").contains("pre-registered-client-secret"));

    let b2 = resolve_subagent_mcp_credential_boundary(
        &srv,
        &CancellationToken::new(),
        &marker_sources(make_rec("rotated-client-secret")),
    )
    .await
    .unwrap();
    assert_ne!(b2.revision, b1.revision);
}

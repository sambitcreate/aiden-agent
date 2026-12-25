//! port-of: main/services/mcp-oauth-session.test.ts

mod tool_catalog_marker;

use std::time::Duration;

use aiden_core::SequentialIds;
use aiden_json::Value;
use aiden_mcp_oauth::client::{DiscoveryOptions, discover_mcp_oauth};
use aiden_mcp_oauth::http::HttpResponse;
use aiden_mcp_oauth::metadata::{DiscoveryState, MetadataOverrideOptions, load_mcp_oauth_metadata_override};
use aiden_mcp_oauth::session::{
    CallbackResult, ClientInformation, MCP_REJECTED_REFRESH_RESTORE_MS, McpOAuthAuthorizationFlow, McpOAuthSession,
    McpOAuthSessionTransaction, OAuthTokens, ObservedTokens, has_mcp_oauth_session_data, mcp_authorization_binding,
    mcp_interactive_authorization_scope, mcp_oauth_grant_identity, mcp_oauth_sign_in_state, mcp_scope_tokens,
    mcp_token_refresh_due_at, parse_mcp_oauth_session, same_mcp_oauth_grant, same_mcp_oauth_issuer,
    session_after_token_invalidation, session_for_fresh_mcp_authorization, session_for_mcp_authorization_attempt,
    session_matches_mcp_binding, session_with_mcp_client_information, session_with_refreshed_mcp_tokens,
    session_with_saved_mcp_tokens, usable_mcp_client_information,
};
use aiden_mcp_oauth::urls::{parse_mcp_oauth_endpoint_url, parse_mcp_oauth_metadata_override_url};

use crate::support::{ClosureHttp, value};

fn ids() -> SequentialIds {
    SequentialIds::new(7, 0)
}

fn tokens(access: &str) -> OAuthTokens {
    OAuthTokens { access_token: access.to_owned(), token_type: "bearer".to_owned(), ..OAuthTokens::default() }
}

fn binding() -> String {
    mcp_authorization_binding("https://mcp.example.test/mcp", None, None).unwrap()
}

/// ts: fresh MCP authorization drops the registration, tokens and verifier but keeps granted scope
#[test]
fn fresh_mcp_authorization_drops_the_registration_tokens_and_verifier_but_keeps_granted_scope() {
    let session = McpOAuthSession {
        authorization_binding: Some("https://mcp.example.test/mcp".to_owned()),
        client_information: Some(ClientInformation {
            client_id: "client-1".to_owned(),
            client_secret: Some("secret-1".to_owned()),
            ..ClientInformation::default()
        }),
        tokens: Some(OAuthTokens { scope: Some("files.read".to_owned()), ..tokens("old-token") }),
        code_verifier: Some("old-verifier".to_owned()),
        ..McpOAuthSession::default()
    };
    let fresh = session_for_fresh_mcp_authorization(&session, session.authorization_binding.as_deref().unwrap());
    assert_eq!(
        fresh,
        McpOAuthSession {
            authorization_binding: Some("https://mcp.example.test/mcp".to_owned()),
            granted_scope: Some("files.read".to_owned()),
            ..McpOAuthSession::default()
        }
    );
    assert_eq!(session.tokens.unwrap().access_token, "old-token", "the rollback snapshot must not mutate");
    assert_eq!(
        session.client_information.unwrap().client_id,
        "client-1",
        "the rollback snapshot keeps its registration"
    );
}

/// ts: fresh MCP authorization starts empty without a prior registration
#[test]
fn fresh_mcp_authorization_starts_empty_without_a_prior_registration() {
    let session = McpOAuthSession {
        tokens: Some(tokens("old-token")),
        code_verifier: Some("old-verifier".to_owned()),
        ..McpOAuthSession::default()
    };
    assert_eq!(
        session_for_fresh_mcp_authorization(&session, "https://mcp.example.test/mcp"),
        McpOAuthSession::bound("https://mcp.example.test/mcp")
    );
}

/// ts: registration is discarded when the protected-resource endpoint changes
#[test]
fn registration_is_discarded_when_the_protected_resource_endpoint_changes() {
    let old = McpOAuthSession {
        authorization_binding: Some("https://mcp.example.test/mcp".to_owned()),
        client_information: Some(ClientInformation {
            client_id: "client-1".to_owned(),
            ..ClientInformation::default()
        }),
        ..McpOAuthSession::default()
    };
    assert_eq!(
        session_for_fresh_mcp_authorization(&old, "https://attacker.example/mcp"),
        McpOAuthSession::bound("https://attacker.example/mcp")
    );
    assert_eq!(session_matches_mcp_binding(&old, "https://attacker.example/mcp"), false);
}

/// ts: authorization binding preserves resource queries while removing fragments and trailing slash
#[test]
fn authorization_binding_preserves_resource_queries_while_removing_fragments_and_trailing_slash() {
    assert_eq!(
        mcp_authorization_binding("https://MCP.Example.test/mcp/?tenant=a#fragment", None, None).unwrap(),
        "https://mcp.example.test/mcp?tenant=a"
    );
    assert_ne!(
        mcp_authorization_binding("https://mcp.example.test/mcp?tenant=a", None, None).unwrap(),
        mcp_authorization_binding("https://mcp.example.test/mcp?tenant=b", None, None).unwrap()
    );
    assert_eq!(
        session_matches_mcp_binding(
            &McpOAuthSession {
                // Old builds discarded the query; fail closed and require fresh auth.
                authorization_binding: Some("https://mcp.example.test/mcp".to_owned()),
                ..McpOAuthSession::default()
            },
            "https://mcp.example.test/mcp?tenant=a",
        ),
        false
    );
}

/// ts: a stored client secret is usable until its server-issued expiry
#[test]
fn a_stored_client_secret_is_usable_until_its_server_issued_expiry() {
    let now = 1_793_000_000_000.0;
    let registration = |expires_at: Option<f64>| ClientInformation {
        client_id: "c".to_owned(),
        redirect_uris: vec!["http://127.0.0.1/callback".to_owned()],
        client_secret: Some("s".to_owned()),
        client_secret_expires_at: expires_at,
        ..ClientInformation::default()
    };
    assert_eq!(
        usable_mcp_client_information(Some(&registration(None)), now).unwrap().client_secret.as_deref(),
        Some("s")
    );
    assert_eq!(
        usable_mcp_client_information(Some(&registration(Some(0.0))), now).unwrap().client_secret.as_deref(),
        Some("s")
    );
    assert_eq!(
        usable_mcp_client_information(Some(&registration(Some(now / 1000.0 + 60.0))), now)
            .unwrap()
            .client_secret
            .as_deref(),
        Some("s")
    );
    assert_eq!(
        usable_mcp_client_information(Some(&registration(Some(now / 1000.0 - 1.0))), now),
        None,
        "an expired secret forces a new registration"
    );
    assert_eq!(usable_mcp_client_information(None, now), None);
}

/// ts: a stored client secret survives the encrypted round trip and malformed secrets are rejected
#[test]
fn a_stored_client_secret_survives_the_encrypted_round_trip_and_malformed_secrets_are_rejected() {
    let information = ClientInformation {
        client_id: "c".to_owned(),
        redirect_uris: vec!["http://127.0.0.1/callback".to_owned()],
        client_secret: Some("s".to_owned()),
        client_secret_expires_at: Some(0.0),
        ..ClientInformation::default()
    };
    let session =
        session_with_mcp_client_information(&McpOAuthSession::default(), "https://mcp.example.test/mcp", &information);
    let restored = parse_mcp_oauth_session(&aiden_json::parse(&session.to_json_text()).unwrap()).unwrap();
    assert_eq!(restored.client_information.as_ref().unwrap().client_secret.as_deref(), Some("s"));
    assert_eq!(restored.client_information.unwrap().client_secret_expires_at, Some(0.0));
    for malformed in [
        value("{\"clientInformation\":{\"client_id\":\"c\",\"client_secret\":7}}"),
        value(
            "{\"clientInformation\":{\"client_id\":\"c\",\"client_secret\":\"s\",\"client_secret_expires_at\":\"never\"}}",
        ),
    ] {
        assert!(parse_mcp_oauth_session(&malformed).unwrap_err().contains("secret is malformed"));
    }
}

/// ts: a public registration answered with an empty secret still stores a readable session
#[test]
fn a_public_registration_answered_with_an_empty_secret_still_stores_a_readable_session() {
    let information = ClientInformation {
        client_id: "c".to_owned(),
        redirect_uris: vec!["http://127.0.0.1/callback".to_owned()],
        client_secret: Some(String::new()),
        client_secret_expires_at: Some(0.0),
        token_endpoint_auth_method: Some("none".to_owned()),
        ..ClientInformation::default()
    };
    let session =
        session_with_mcp_client_information(&McpOAuthSession::default(), "https://mcp.example.test/mcp", &information);
    let restored = parse_mcp_oauth_session(&aiden_json::parse(&session.to_json_text()).unwrap()).unwrap();
    assert_eq!(restored.client_information.as_ref().unwrap().client_id, "c");
    assert_eq!(restored.client_information.unwrap().client_secret, None);
}

/// ts: OAuth session data detection distinguishes an absent rollback snapshot
#[test]
fn oauth_session_data_detection_distinguishes_an_absent_rollback_snapshot() {
    assert_eq!(has_mcp_oauth_session_data(&McpOAuthSession::default()), false);
    assert_eq!(
        has_mcp_oauth_session_data(&McpOAuthSession { tokens: Some(tokens("token")), ..McpOAuthSession::default() }),
        true
    );
}

/// ts: interactive authorization buffers replacement credentials until explicit commit
#[test]
fn interactive_authorization_buffers_replacement_credentials_until_explicit_commit() {
    let previous = McpOAuthSession {
        authorization_binding: Some("https://mcp.example.test/mcp".to_owned()),
        tokens: Some(tokens("old-token")),
        ..McpOAuthSession::default()
    };
    let mut transaction = McpOAuthSessionTransaction::new(session_for_fresh_mcp_authorization(
        &previous,
        previous.authorization_binding.as_deref().unwrap(),
    ));
    let mut staged = transaction.read();
    staged.tokens = Some(tokens("new-token"));
    transaction.replace(staged);
    assert_eq!(previous.tokens.as_ref().unwrap().access_token, "old-token");
    assert_eq!(transaction.read().tokens.as_ref().unwrap().access_token, "new-token");
    let mut leaked = transaction.read();
    leaked.tokens.as_mut().unwrap().access_token = "mutated-outside".to_owned();
    assert_eq!(transaction.read().tokens.as_ref().unwrap().access_token, "new-token");
}

/// ts: decrypted MCP sessions reject malformed roots and known fields
#[test]
fn decrypted_mcp_sessions_reject_malformed_roots_and_known_fields() {
    for malformed in [
        "null",
        "[]",
        "{\"tokens\":null}",
        "{\"tokens\":{\"access_token\":\"token\"}}",
        "{\"clientInformation\":{\"client_id\":7}}",
        "{\"codeVerifier\":7}",
        "{\"grantedScope\":[]}",
    ] {
        let error = parse_mcp_oauth_session(&value(malformed)).unwrap_err();
        assert!(error.contains("MCP OAuth"), "{malformed}: {error}");
    }
}

fn started_flow(require_issuer: bool) -> McpOAuthAuthorizationFlow {
    let mut flow = McpOAuthAuthorizationFlow::with_state(None, "state-1");
    let discovery = value(&format!(
        r#"{{"authorizationServerUrl":"https://accounts.example.test/tenant","authorizationServerMetadata":{{"issuer":"https://accounts.example.test/tenant","authorization_endpoint":"https://accounts.example.test/authorize","token_endpoint":"https://accounts.example.test/token","response_types_supported":["code"],"authorization_response_iss_parameter_supported":{require_issuer}}}}}"#
    ));
    flow.save_discovery(&DiscoveryState::from_value(&discovery).unwrap()).unwrap();
    let url = url::Url::parse(&format!("https://accounts.example.test/authorize?state={}", flow.state)).unwrap();
    flow.authorization_url(&url, None).unwrap();
    flow
}

fn callback_url(query: &str) -> url::Url {
    url::Url::parse(&format!("http://127.0.0.1/callback?{query}")).unwrap()
}

/// ts: callbacks require the active sign-in state and do not consume it on a rejected callback
#[test]
fn callbacks_require_the_active_sign_in_state_and_do_not_consume_it_on_a_rejected_callback() {
    let mut flow = started_flow(false);
    for query in [
        "code=unrelated".to_owned(),
        "code=unrelated&state=wrong".to_owned(),
        format!("code=unrelated&state={0}&state={0}", flow.state),
    ] {
        assert!(flow.callback(&callback_url(&query)).unwrap_err().contains("state"), "{query}");
    }
    let valid = callback_url(&format!("code=accepted&state={}", flow.state));
    assert_eq!(flow.callback(&valid).unwrap(), CallbackResult::Code("accepted".to_owned()));
    assert!(flow.callback(&valid).unwrap_err().contains("state"), "authorization codes must not be accepted twice");
    let mut unstarted = McpOAuthAuthorizationFlow::with_state(None, "early-state");
    let state = unstarted.state.clone();
    assert!(unstarted.callback(&callback_url(&format!("code=early&state={state}"))).unwrap_err().contains("state"));
}

/// ts: callback issuer must match discovered issuer, including tenant and trailing slash
#[test]
fn callback_issuer_must_match_discovered_issuer_including_tenant_and_trailing_slash() {
    let mut flow = started_flow(true);
    for issuer in [
        None,
        Some("https://other.example.test/tenant"),
        Some("https://accounts.example.test/other"),
        Some("https://accounts.example.test/tenant/"),
    ] {
        let mut query = format!("code=untrusted&state={}", flow.state);
        if let Some(issuer) = issuer {
            query.push_str(&format!("&iss={}", urlencode(issuer)));
        }
        assert!(flow.callback(&callback_url(&query)).unwrap_err().contains("issuer"), "{issuer:?}");
    }
    let mut valid = callback_url(&format!("code=trusted&state={}", flow.state));
    valid.query_pairs_mut().append_pair("iss", "https://accounts.example.test/tenant");
    assert_eq!(flow.callback(&valid).unwrap(), CallbackResult::Code("trusted".to_owned()));
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// ts: optional issuer remains compatible when absent but never accepts a mismatched or duplicate issuer
#[test]
fn optional_issuer_remains_compatible_when_absent_but_never_accepts_a_mismatched_or_duplicate_issuer() {
    let mut flow = started_flow(false);
    let mut callback = callback_url(&format!("code=code&state={}", flow.state));
    callback.query_pairs_mut().append_pair("iss", "https://wrong.example.test");
    assert!(flow.callback(&callback).unwrap_err().contains("issuer"));
    let mut callback = callback_url(&format!("code=code&state={}", flow.state));
    callback.query_pairs_mut().append_pair("iss", "https://accounts.example.test/tenant");
    callback.query_pairs_mut().append_pair("iss", "https://accounts.example.test/tenant");
    assert!(flow.callback(&callback).unwrap_err().contains("issuer"));
    let callback = callback_url(&format!("code=code&state={}", flow.state));
    assert_eq!(flow.callback(&callback).unwrap(), CallbackResult::Code("code".to_owned()));
}

/// ts: provider denials are bound to state and ambiguous callback payloads cannot complete sign-in
#[test]
fn provider_denials_are_bound_to_state_and_ambiguous_callback_payloads_cannot_complete_sign_in() {
    let mut flow = started_flow(false);
    for query in ["code=a&code=b", "code=a&error=access_denied", "code=", "error="] {
        assert!(
            flow.callback(&callback_url(&format!("state={}&{query}", flow.state))).unwrap_err().contains("result"),
            "{query}"
        );
    }
    assert!(flow.callback(&callback_url("state=wrong&error=access_denied")).unwrap_err().contains("state"));
    let description = format!("Admin\u{0} approval\nrequired {}", "x".repeat(400));
    let mut denied_url = callback_url(&format!("state={}", flow.state));
    denied_url.query_pairs_mut().append_pair("error", "access_denied").append_pair("error_description", &description);
    let CallbackResult::Error(denied) = flow.callback(&denied_url).unwrap() else { panic!("expected a denial") };
    assert!(
        denied.message().starts_with("Sign-in was denied in the browser: Admin approval required x"),
        "{}",
        denied.message()
    );
    assert!(denied.message().ends_with('…'), "{}", denied.message());
    assert!(denied.message().chars().count() < 360);
    let mut odd = started_flow(false);
    let mut unusual_url = callback_url(&format!("state={}", odd.state));
    unusual_url.query_pairs_mut().append_pair("error", "<script>");
    let CallbackResult::Error(unusual) = odd.callback(&unusual_url).unwrap() else { panic!("expected a denial") };
    assert_eq!(
        unusual.message(),
        "The authorization server returned “invalid_response”.",
        "an error code that is not a token is not echoed"
    );
}

/// ts: step-up authorization retains granted scopes only for the same protected-resource binding
#[test]
fn step_up_authorization_retains_granted_scopes_only_for_the_same_protected_resource_binding() {
    let session = McpOAuthSession {
        authorization_binding: Some("https://mcp.example.test/mcp?tenant=one".to_owned()),
        tokens: Some(OAuthTokens { scope: Some("files.read offline_access".to_owned()), ..tokens("old") }),
        ..McpOAuthSession::default()
    };
    let fresh = session_for_fresh_mcp_authorization(&session, session.authorization_binding.as_deref().unwrap());
    assert_eq!(fresh.tokens, None);
    assert_eq!(fresh.granted_scope.as_deref(), Some("files.read offline_access"));
    let mut flow = McpOAuthAuthorizationFlow::with_state(None, "state-1");
    let request = flow
        .authorization_url(
            &url::Url::parse(&format!(
                "https://accounts.example.test/authorize?state={}&scope=files.write%20files.read",
                flow.state
            ))
            .unwrap(),
            fresh.granted_scope.as_deref(),
        )
        .unwrap();
    assert_eq!(
        request.query_pairs().find(|(name, _)| name == "scope").map(|(_, value)| value.into_owned()),
        Some("files.read offline_access files.write".to_owned())
    );
    assert_eq!(
        request.query_pairs().find(|(name, _)| name == "prompt").map(|(_, value)| value.into_owned()),
        Some("consent".to_owned())
    );
    let mut explicit = McpOAuthAuthorizationFlow::with_state(None, "state-2");
    let prompt = explicit
        .authorization_url(
            &url::Url::parse(&format!("https://accounts.example.test/authorize?state={}&prompt=login", explicit.state))
                .unwrap(),
            Some("offline_access"),
        )
        .unwrap();
    assert_eq!(
        prompt.query_pairs().find(|(name, _)| name == "prompt").map(|(_, value)| value.into_owned()),
        Some("login".to_owned())
    );
    assert_eq!(
        session_for_fresh_mcp_authorization(&session, "https://mcp.example.test/mcp?tenant=two"),
        McpOAuthSession::bound("https://mcp.example.test/mcp?tenant=two")
    );
}

/// ts: decrypted MCP sessions preserve compatible future fields
#[test]
fn decrypted_mcp_sessions_preserve_compatible_future_fields() {
    let parsed = parse_mcp_oauth_session(&value(
        "{\"authorizationBinding\":\"https://mcp.example.test/mcp\",\"tokens\":{\"access_token\":\"token\",\"token_type\":\"bearer\",\"future_token_hint\":{\"mode\":\"device\"}},\"futureSessionState\":{\"generation\":2}}",
    ))
    .unwrap();
    assert_eq!(parsed.extra.get("futureSessionState"), Some(&value("{\"generation\":2}")));
    assert_eq!(parsed.tokens.unwrap().extra.get("future_token_hint"), Some(&value("{\"mode\":\"device\"}")));
}

/// ts: a token refresh keeps the same grant; re-authorization, revocation and sign-out do not
#[test]
fn a_token_refresh_keeps_the_same_grant_re_authorization_revocation_and_sign_out_do_not() {
    let binding = binding();
    let granted = session_with_saved_mcp_tokens(
        &session_with_mcp_client_information(
            &session_for_mcp_authorization_attempt(&McpOAuthSession::default(), &binding, "grant-1"),
            &binding,
            &ClientInformation {
                client_id: "client-1".to_owned(),
                redirect_uris: vec!["http://127.0.0.1:49152/callback".to_owned()],
                ..ClientInformation::default()
            },
        ),
        &binding,
        &OAuthTokens {
            access_token: "access-1".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_in: Some(3600.0),
            scope: Some("pages.read pages.write".to_owned()),
            ..OAuthTokens::default()
        },
        None,
        0.0,
    );
    let refreshed = session_with_saved_mcp_tokens(
        &granted,
        &binding,
        &OAuthTokens {
            access_token: "access-2".to_owned(),
            token_type: "bearer".to_owned(),
            refresh_token: Some("refresh-2".to_owned()),
            expires_in: Some(3599.0),
            ..OAuthTokens::default()
        },
        None,
        1_000.0,
    );
    assert_eq!(same_mcp_oauth_grant(&granted, &refreshed), true);
    let reauthorized = session_with_saved_mcp_tokens(
        &session_for_mcp_authorization_attempt(&refreshed, &binding, "grant-2"),
        &binding,
        &OAuthTokens {
            access_token: "access-other".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-other".to_owned()),
            scope: Some("pages.read pages.write".to_owned()),
            ..OAuthTokens::default()
        },
        None,
        2_000.0,
    );
    assert_eq!(same_mcp_oauth_grant(&refreshed, &reauthorized), false, "an explicit sign-in is a new grant");
    let mut revoked = refreshed.clone();
    revoked.tokens = None;
    assert_eq!(same_mcp_oauth_grant(&refreshed, &revoked), false);
    assert_eq!(same_mcp_oauth_grant(&refreshed, &McpOAuthSession::default()), false);
    assert_eq!(
        same_mcp_oauth_grant(
            &refreshed,
            &session_with_saved_mcp_tokens(
                &refreshed,
                &binding,
                &OAuthTokens {
                    access_token: "narrow".to_owned(),
                    token_type: "Bearer".to_owned(),
                    refresh_token: Some("r".to_owned()),
                    scope: Some("pages.read".to_owned()),
                    ..OAuthTokens::default()
                },
                None,
                3_000.0
            )
        ),
        false,
        "a narrower granted scope is a grant change"
    );
    let mut other_client = refreshed.clone();
    other_client.client_information = Some(ClientInformation {
        client_id: "client-2".to_owned(),
        redirect_uris: vec!["http://127.0.0.1:49152/callback".to_owned()],
        ..ClientInformation::default()
    });
    assert_eq!(same_mcp_oauth_grant(&refreshed, &other_client), false);
    assert_eq!(mcp_oauth_grant_identity(&McpOAuthSession::default()), None);
}

/// ts: quote-only scope remnants are never requested as scopes
#[test]
fn quote_only_scope_remnants_are_never_requested_as_scopes() {
    let mut flow = McpOAuthAuthorizationFlow::with_state(None, "state-1");
    let url = flow
        .authorization_url(
            &url::Url::parse(&format!("https://login.example.test/authorize?state={}&scope=%22%22", flow.state))
                .unwrap(),
            Some("''"),
        )
        .unwrap();
    assert_eq!(url.query_pairs().any(|(name, _)| name == "scope"), false);
    assert_eq!(mcp_scope_tokens(&[Some("\"\""), Some("''")]), Vec::<String>::new());
}

/// ts: a late refresh response neither overwrites newer tokens nor restores a signed-out session
#[test]
fn a_late_refresh_response_neither_overwrites_newer_tokens_nor_restores_a_signed_out_session() {
    let binding = binding();
    let presented = ObservedTokens {
        access_token: "access-1".to_owned(),
        refresh_token: Some("refresh-1".to_owned()),
        grant_id: None,
    };
    let late = OAuthTokens {
        access_token: "access-2".to_owned(),
        token_type: "Bearer".to_owned(),
        refresh_token: Some("refresh-2".to_owned()),
        ..OAuthTokens::default()
    };
    let current = McpOAuthSession {
        authorization_binding: Some(binding.clone()),
        tokens: Some(OAuthTokens { refresh_token: Some("refresh-1".to_owned()), ..tokens("access-1") }),
        ..McpOAuthSession::default()
    };
    assert_eq!(
        session_with_refreshed_mcp_tokens(&current, &binding, Some(&presented), &late, None, 0.0)
            .unwrap()
            .tokens
            .unwrap()
            .refresh_token
            .as_deref(),
        Some("refresh-2")
    );
    let rotated = McpOAuthSession {
        authorization_binding: Some(binding.clone()),
        tokens: Some(OAuthTokens { refresh_token: Some("refresh-3".to_owned()), ..tokens("access-3") }),
        ..McpOAuthSession::default()
    };
    assert_eq!(session_with_refreshed_mcp_tokens(&rotated, &binding, Some(&presented), &late, None, 0.0), None);
    assert_eq!(
        session_with_refreshed_mcp_tokens(
            &McpOAuthSession::bound(&binding),
            &binding,
            Some(&presented),
            &late,
            None,
            0.0
        ),
        None
    );
}

/// ts: a rotation of a refresh token another client gave up on is restored only for the same grant, in time
#[test]
fn a_rotation_of_a_refresh_token_another_client_gave_up_on_is_restored_only_for_the_same_grant_in_time() {
    let binding = binding();
    let presented = ObservedTokens {
        access_token: "access-1".to_owned(),
        refresh_token: Some("refresh-1".to_owned()),
        grant_id: Some("grant-1".to_owned()),
    };
    let rotation = OAuthTokens {
        access_token: "access-2".to_owned(),
        token_type: "Bearer".to_owned(),
        refresh_token: Some("refresh-2".to_owned()),
        ..OAuthTokens::default()
    };
    let signed_in = McpOAuthSession {
        authorization_binding: Some(binding.clone()),
        grant_id: Some("grant-1".to_owned()),
        tokens: Some(OAuthTokens { refresh_token: Some("refresh-1".to_owned()), ..tokens("access-1") }),
        ..McpOAuthSession::default()
    };
    let at = 1_000_000.0;
    let rejected = parse_mcp_oauth_session(
        &aiden_json::parse(&session_after_token_invalidation(&signed_in, Some(&presented), at).unwrap().to_json_text())
            .unwrap(),
    )
    .unwrap();
    assert_eq!(rejected.tokens, None);
    assert!(
        !aiden_json::to_string(&rejected.to_value()).contains("refresh-1"),
        "the rejected token itself is not kept"
    );
    let restored =
        session_with_refreshed_mcp_tokens(&rejected, &binding, Some(&presented), &rotation, None, at + 1_000.0)
            .unwrap();
    assert_eq!(restored.tokens.as_ref().unwrap().refresh_token.as_deref(), Some("refresh-2"));
    assert_eq!(restored.grant_id.as_deref(), Some("grant-1"));
    assert_eq!(restored.rejected_refresh, None, "a restored rotation clears the marker");
    assert_eq!(
        session_with_refreshed_mcp_tokens(
            &rejected,
            &binding,
            Some(&presented),
            &rotation,
            None,
            at + MCP_REJECTED_REFRESH_RESTORE_MS + 1.0
        ),
        None
    );
    let other_token = ObservedTokens { refresh_token: Some("refresh-0".to_owned()), ..presented.clone() };
    assert_eq!(
        session_with_refreshed_mcp_tokens(&rejected, &binding, Some(&other_token), &rotation, None, at + 1_000.0),
        None
    );
    let other_grant = ObservedTokens { grant_id: Some("grant-0".to_owned()), ..presented.clone() };
    assert_eq!(
        session_with_refreshed_mcp_tokens(&rejected, &binding, Some(&other_grant), &rotation, None, at + 1_000.0),
        None
    );
    let mut stored_other_grant = rejected.clone();
    stored_other_grant.grant_id = Some("grant-2".to_owned());
    assert_eq!(
        session_with_refreshed_mcp_tokens(
            &stored_other_grant,
            &binding,
            Some(&presented),
            &rotation,
            None,
            at + 1_000.0
        ),
        None
    );
    let newer = session_with_saved_mcp_tokens(
        &rejected,
        &binding,
        &OAuthTokens {
            access_token: "access-9".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-9".to_owned()),
            ..OAuthTokens::default()
        },
        None,
        0.0,
    );
    assert_eq!(newer.rejected_refresh, None);
    assert_eq!(
        session_with_refreshed_mcp_tokens(&newer, &binding, Some(&presented), &rotation, None, at + 1_000.0),
        None
    );
    let malformed = value(&format!("{{\"rejectedRefresh\":{{\"refreshTokenHash\":\"nope\",\"at\":{at}}}}}"));
    assert_eq!(parse_mcp_oauth_session(&malformed).unwrap().rejected_refresh, None);
}

/// ts: saved tokens record when they expire, and a refresh is due 30 seconds before that
#[test]
fn saved_tokens_record_when_they_expire_and_a_refresh_is_due_30_seconds_before_that() {
    let binding = binding();
    let saved_at = 1_000_000.0;
    let saved = session_with_saved_mcp_tokens(
        &McpOAuthSession::bound(&binding),
        &binding,
        &OAuthTokens {
            access_token: "access-1".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_in: Some(3600.0),
            ..OAuthTokens::default()
        },
        None,
        saved_at,
    );
    let stored = parse_mcp_oauth_session(&aiden_json::parse(&saved.to_json_text()).unwrap()).unwrap();
    assert_eq!(stored.expires_at, Some(saved_at + 3_600_000.0));
    assert_eq!(mcp_token_refresh_due_at(&stored), Some(saved_at + 3_600_000.0 - 30_000.0));
    let refreshed = session_with_refreshed_mcp_tokens(
        &stored,
        &binding,
        Some(&ObservedTokens {
            access_token: "access-1".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            grant_id: None,
        }),
        &OAuthTokens {
            access_token: "access-2".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-2".to_owned()),
            expires_in: Some(600.0),
            ..OAuthTokens::default()
        },
        None,
        saved_at + 3_000_000.0,
    )
    .unwrap();
    assert_eq!(refreshed.expires_at, Some(saved_at + 3_000_000.0 + 600_000.0));
    assert_eq!(session_after_token_invalidation(&stored, None, saved_at).unwrap().expires_at, None);
}

/// ts: a token lifetime shorter than a minute is refreshed at half its life, not on every request
#[test]
fn a_token_lifetime_shorter_than_a_minute_is_refreshed_at_half_its_life_not_on_every_request() {
    let binding = binding();
    let saved = session_with_saved_mcp_tokens(
        &McpOAuthSession::bound(&binding),
        &binding,
        &OAuthTokens {
            access_token: "access-1".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            expires_in: Some(20.0),
            ..OAuthTokens::default()
        },
        None,
        5_000.0,
    );
    assert_eq!(mcp_token_refresh_due_at(&saved), Some(15_000.0));
}

/// ts: tokens without a lifetime, without a refresh token or from an older record are refreshed only after a 401
#[test]
fn tokens_without_a_lifetime_without_a_refresh_token_or_from_an_older_record_are_refreshed_only_after_a_401() {
    let binding = binding();
    let no_lifetime = session_with_saved_mcp_tokens(
        &McpOAuthSession::bound(&binding),
        &binding,
        &OAuthTokens {
            access_token: "access-1".to_owned(),
            token_type: "Bearer".to_owned(),
            refresh_token: Some("refresh-1".to_owned()),
            ..OAuthTokens::default()
        },
        None,
        5_000.0,
    );
    assert_eq!(no_lifetime.expires_at, None);
    assert_eq!(mcp_token_refresh_due_at(&no_lifetime), None);
    let not_refreshable = session_with_saved_mcp_tokens(
        &McpOAuthSession::bound(&binding),
        &binding,
        &OAuthTokens {
            access_token: "access-1".to_owned(),
            token_type: "Bearer".to_owned(),
            expires_in: Some(60.0),
            ..OAuthTokens::default()
        },
        None,
        5_000.0,
    );
    assert_eq!(mcp_token_refresh_due_at(&not_refreshable), None);
    let older = parse_mcp_oauth_session(&value(&format!(
        "{{\"authorizationBinding\":\"{binding}\",\"tokens\":{{\"access_token\":\"access-1\",\"token_type\":\"Bearer\",\"refresh_token\":\"refresh-1\",\"expires_in\":3600}}}}"
    )))
    .unwrap();
    assert_eq!(mcp_token_refresh_due_at(&older), None);
    for expires_at in [value("\"soon\""), value("-1"), value("null")] {
        let mut document = older.to_value();
        if let Some(object) = document.as_object_mut() {
            object.insert("expiresAt".to_owned(), expires_at);
        }
        let parsed = parse_mcp_oauth_session(&document).unwrap();
        assert_eq!(parsed.expires_at, None);
        assert_eq!(parsed.tokens.unwrap().access_token, "access-1");
    }
}

/// ts: OAuth endpoint and metadata URL helpers isolate remote servers from loopback, plaintext, credentials, and fragments
#[test]
fn oauth_endpoint_and_metadata_url_helpers_isolate_remote_servers_from_loopback_plaintext_credentials_and_fragments() {
    let remote_service = "https://remote-mcp.example/mcp";
    for rejected in [
        "http://remote-auth.example/authorize",
        "http://127.0.0.1:3000/authorize",
        "https://127.0.0.1:3000/authorize",
        "https://127.0.0.2:3000/authorize",
        "https://localhost:3000/authorize",
        "https://idp.localhost:3000/authorize",
        "https://[::1]:3000/authorize",
        "https://[::]:3000/authorize",
        "https://0.0.0.0:3000/authorize",
        "https://169.254.169.254/latest/meta-data",
        "https://[fe80::1]/authorize",
        "https://[::ffff:127.0.0.1]/authorize",
        "https://[64:ff9b::127.0.0.1]/authorize",
        "https://[64:ff9b::1]/authorize",
        "https://[::2]/authorize",
        "https://[64:ff9b:1:abcd:a:0:800:0]/authorize",
        "https://[64:ff9b:1:abcd:7f:0:100:0]/authorize",
        "https://[2002:7f00:1::1]/authorize",
        "https://canary-user:canary-pass@remote-auth.example/authorize",
        "https://canary-user@remote-auth.example/authorize",
        "https://remote-auth.example/authorize#fragment",
    ] {
        assert!(
            parse_mcp_oauth_endpoint_url(rejected, Some(remote_service)).unwrap_err().contains("OAuth endpoint URL"),
            "{rejected}"
        );
        assert!(
            parse_mcp_oauth_metadata_override_url(rejected, Some(remote_service))
                .unwrap_err()
                .contains("OAuth metadata URL"),
            "{rejected}"
        );
    }
    assert_eq!(
        parse_mcp_oauth_endpoint_url("https://remote-auth.example/authorize?client_id=a", Some(remote_service))
            .unwrap(),
        "https://remote-auth.example/authorize?client_id=a"
    );
    let server = |url: Option<&str>, metadata: &str| aiden_mcp::server::McpServer {
        id: "s".to_owned(),
        name: "S".to_owned(),
        transport: aiden_mcp::server::McpTransport::Http,
        url: url.map(str::to_owned),
        oauth: true,
        auth_server_metadata_url: Some(metadata.to_owned()),
        ..aiden_mcp::server::McpServer::default()
    };
    assert!(
        aiden_mcp::server::mcp_oauth_metadata_url_for_server(&server(
            Some(remote_service),
            "http://127.0.0.1:3000/metadata"
        ))
        .unwrap_err()
        .contains("OAuth metadata URL")
    );
    assert_eq!(
        aiden_mcp::server::mcp_oauth_metadata_url_for_server(&server(
            Some("http://127.0.0.1:8080/mcp"),
            "http://127.0.0.1:3000/metadata"
        ))
        .unwrap()
        .as_deref(),
        Some("http://127.0.0.1:3000/metadata")
    );
    for loopback_service in ["http://127.0.0.1:8080/mcp", "http://localhost:8080/mcp", "http://[::1]:8080/mcp"] {
        assert_eq!(
            parse_mcp_oauth_endpoint_url("http://127.0.0.1:9000/token", Some(loopback_service)).unwrap(),
            "http://127.0.0.1:9000/token"
        );
        assert!(
            parse_mcp_oauth_endpoint_url("http://remote-auth.example/token", Some(loopback_service))
                .unwrap_err()
                .contains("HTTPS")
        );
        assert!(
            parse_mcp_oauth_endpoint_url("http://user:pass@127.0.0.1:9000/token", Some(loopback_service))
                .unwrap_err()
                .contains("credentials")
        );
    }
}

/// ts: saveDiscovery, authorizationUrl, and metadata overrides reject loopback, HTTP, and credentialed endpoints for remote servers
#[test]
fn save_discovery_authorization_url_and_metadata_overrides_reject_loopback_http_and_credentialed_endpoints_for_remote_servers()
 {
    let remote_service = "https://remote-mcp.example/mcp";
    let valid_metadata = value(
        "{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}",
    );
    let with = |patch: Value| {
        let mut metadata = valid_metadata.clone();
        if let (Some(object), Some(patch)) = (metadata.as_object_mut(), patch.as_object()) {
            for (key, value) in patch {
                object.insert(key.clone(), value.clone());
            }
        }
        metadata
    };
    let states = [
        value(
            "{\"authorizationServerUrl\":\"http://127.0.0.1:4000\",\"authorizationServerMetadata\":{\"issuer\":\"http://127.0.0.1:4000\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"resourceMetadataUrl\":\"http://127.0.0.1:4000/.well-known/oauth-protected-resource\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"resourceMetadata\":{\"resource\":\"https://remote-mcp.example/mcp\",\"authorization_servers\":[\"http://127.0.0.1:4000\"]},\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"http://canary-user:canary-pass@remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://canary-user:canary-pass@remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"http://127.0.0.1:4000/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://127.0.0.1:4000/token\",\"registration_endpoint\":\"https://remote-auth.example/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"http://127.0.0.1:4000/register\",\"response_types_supported\":[\"code\"]}}",
        ),
        value(
            "{\"authorizationServerUrl\":\"https://remote-auth.example\",\"authorizationServerMetadata\":{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://localhost:4000/register\",\"response_types_supported\":[\"code\"]}}",
        ),
    ];
    for state in states {
        let mut flow = McpOAuthAuthorizationFlow::with_state(Some(remote_service), "state-1");
        assert!(
            flow.save_discovery(&DiscoveryState::from_value(&state).unwrap())
                .unwrap_err()
                .contains("OAuth endpoint URL")
        );
        assert_eq!(flow.discovery_state(), None);
    }
    let mut remote_flow = McpOAuthAuthorizationFlow::with_state(Some(remote_service), "state-1");
    assert!(
        remote_flow
            .authorization_url(
                &url::Url::parse(&format!("http://remote-auth.example/authorize?state={}", remote_flow.state)).unwrap(),
                None
            )
            .unwrap_err()
            .contains("HTTPS")
    );
    assert!(
        remote_flow
            .authorization_url(
                &url::Url::parse(&format!(
                    "https://user:pass@remote-auth.example/authorize?state={}",
                    remote_flow.state
                ))
                .unwrap(),
                None
            )
            .unwrap_err()
            .contains("credentials")
    );
    assert!(
        remote_flow
            .authorization_url(
                &url::Url::parse(&format!("https://127.0.0.1:4443/authorize?state={}", remote_flow.state)).unwrap(),
                None
            )
            .unwrap_err()
            .contains("loopback")
    );
    let mut loopback_flow = McpOAuthAuthorizationFlow::with_state(Some("http://127.0.0.1:8080/mcp"), "state-1");
    loopback_flow
        .save_discovery(&DiscoveryState::from_value(&value(
            "{\"authorizationServerUrl\":\"http://127.0.0.1:8080\",\"authorizationServerMetadata\":{\"issuer\":\"http://127.0.0.1:8080\",\"authorization_endpoint\":\"http://127.0.0.1:8080/authorize\",\"token_endpoint\":\"http://127.0.0.1:8080/token\",\"registration_endpoint\":\"http://127.0.0.1:8080/register\",\"response_types_supported\":[\"code\"]}}",
        ))
        .unwrap())
        .unwrap();
    assert_eq!(
        loopback_flow
            .authorization_url(
                &url::Url::parse(&format!("http://127.0.0.1:8080/authorize?state={}", loopback_flow.state)).unwrap(),
                None
            )
            .unwrap()
            .origin()
            .ascii_serialization(),
        "http://127.0.0.1:8080"
    );
    let headers = std::collections::BTreeMap::new();
    let options = MetadataOverrideOptions {
        service_url: remote_service,
        service_headers: &headers,
        timeout: Duration::from_secs(5),
        is_current: None,
    };
    let insecure = ClosureHttp(|_: &aiden_mcp_oauth::http::HttpRequest| {
        Ok(HttpResponse::json(
            200,
            &aiden_json::to_string(&value(
                "{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"response_types_supported\":[\"code\"]}",
            )),
        ))
    });
    let _ = with(value("{}"));
    assert!(
        load_mcp_oauth_metadata_override(&insecure, "http://127.0.0.1:4000/config", &options)
            .unwrap_err()
            .message()
            .contains("HTTPS")
    );
    let loopback_registration = ClosureHttp(|_: &aiden_mcp_oauth::http::HttpRequest| {
        Ok(HttpResponse::json(
            200,
            &aiden_json::to_string(&value(
                "{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"registration_endpoint\":\"https://127.0.0.1:4000/register\",\"response_types_supported\":[\"code\"]}",
            )),
        ))
    });
    assert!(
        load_mcp_oauth_metadata_override(&loopback_registration, "https://remote-auth.example/config", &options)
            .unwrap_err()
            .message()
            .contains("loopback")
    );
    let protect = ClosureHttp(|request: &aiden_mcp_oauth::http::HttpRequest| {
        if request.url.contains("oauth-protected-resource") {
            Ok(HttpResponse::json(
                200,
                "{\"resource\":\"https://remote-mcp.example/mcp\",\"authorization_servers\":[\"http://127.0.0.1:4000\"]}",
            ))
        } else {
            Ok(HttpResponse::json(
                200,
                &aiden_json::to_string(&value(
                    "{\"issuer\":\"https://remote-auth.example\",\"authorization_endpoint\":\"https://remote-auth.example/authorize\",\"token_endpoint\":\"https://remote-auth.example/token\",\"response_types_supported\":[\"code\"]}",
                )),
            ))
        }
    });
    assert!(
        load_mcp_oauth_metadata_override(&protect, "https://remote-auth.example/config", &options)
            .unwrap_err()
            .message()
            .contains("HTTPS")
    );
    assert_eq!(same_mcp_oauth_issuer(Some("https://a.test"), Some("https://a.test/")), true);
    assert_eq!(mcp_oauth_sign_in_state(&McpOAuthSession::default(), None).has_session, false);
    let _ = discover_mcp_oauth;
    let _ = DiscoveryOptions {
        service_url: remote_service,
        service_headers: headers.clone(),
        metadata_url: None,
        resource_metadata_url: None,
        timeout: Duration::from_secs(5),
        is_current: None,
    };
    let _ = ids();
    let _ = mcp_interactive_authorization_scope(Some("https://mcp.example.test/mcp"), Some("files.read"));
}

mod fetch_policy_guards {
    //! The two `createMcpFetchPolicy` cases of this file, against `aiden_mcp::fetch_policy`: the
    //! policy every OAuth discovery, registration and token request of a remote server goes through.

    use std::collections::HashMap;
    use std::net::IpAddr;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use aiden_mcp::fetch_policy::{
        DnsLookup, FetchRequest, FetchResponse, FetchSend, McpFetch, McpFetchPolicy, McpFetchPolicyOptions,
    };
    use aiden_mcp::rpc::{McpError, McpFuture};

    struct CountingFetch(Arc<AtomicUsize>);

    impl McpFetch for CountingFetch {
        fn fetch<'a>(&'a self, _request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(FetchResponse::bytes(200, b"{\"ok\":true}".to_vec())) })
        }
    }

    fn lookup_from(table: &[(&str, &[&str])]) -> Arc<dyn DnsLookup> {
        let table: HashMap<String, Vec<IpAddr>> = table
            .iter()
            .map(|(host, addresses)| {
                ((*host).to_owned(), addresses.iter().map(|address| address.parse().unwrap()).collect())
            })
            .collect();
        Arc::new(move |host: &str| {
            table
                .get(host)
                .cloned()
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("ENOTFOUND {host}")))
        })
    }

    fn policy(service_url: &str, lookup: Arc<dyn DnsLookup>, dispatched: &Arc<AtomicUsize>) -> Arc<McpFetchPolicy> {
        let mut options = McpFetchPolicyOptions::new(service_url, Arc::new(CountingFetch(Arc::clone(dispatched))));
        options.lookup = Some(lookup);
        McpFetchPolicy::new(options).unwrap()
    }

    fn token_post(url: &str) -> FetchRequest {
        FetchRequest::post(url, b"grant_type=refresh_token".to_vec())
            .header("content-type", "application/x-www-form-urlencoded")
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    async fn refused(policy: &McpFetchPolicy, request: FetchRequest, host: &str, context: &str) {
        let error = policy.call(request).await.expect_err(context).to_string();
        assert!(error.contains(&format!("Could not reach {host}")), "{context}: {error}");
    }

    /// ts: MCP fetch policy enforces DNS and socket IP guards for public and private enterprise remote servers
    #[test]
    fn mcp_fetch_policy_enforces_dns_and_socket_ip_guards_for_public_and_private_enterprise_remote_servers() {
        runtime().block_on(async {
            // 1. A public remote server blocks loopback, link-local and private targets.
            for blocked in [
                "127.0.0.1",
                "::1",
                "::ffff:127.0.0.1",
                "169.254.169.254",
                "fe80::1",
                "10.0.0.8",
                "192.168.1.20",
                "fd00::1",
            ] {
                let dispatched = Arc::new(AtomicUsize::new(0));
                let policy = policy(
                    "https://public-mcp.example/mcp",
                    lookup_from(&[("public-mcp.example", &["93.184.216.34"]), ("oauth-target.example", &[blocked])]),
                    &dispatched,
                );
                refused(&policy, token_post("https://oauth-target.example/token"), "oauth-target.example", blocked)
                    .await;
                assert_eq!(dispatched.load(Ordering::SeqCst), 0, "request to {blocked} must not dispatch");
            }

            // Mixed public + private answers and a post-latch rebinding of the service host are refused.
            let rebind_calls = Arc::new(AtomicUsize::new(0));
            let calls = Arc::clone(&rebind_calls);
            let rebinding: Arc<dyn DnsLookup> = Arc::new(move |host: &str| -> std::io::Result<Vec<IpAddr>> {
                if host == "mixed-auth.example" {
                    return Ok(vec!["93.184.216.34".parse().unwrap(), "10.0.0.7".parse().unwrap()]);
                }
                let first = calls.fetch_add(1, Ordering::SeqCst) == 0;
                Ok(vec![if first { "93.184.216.34" } else { "10.0.0.7" }.parse().unwrap()])
            });
            let dispatched = Arc::new(AtomicUsize::new(0));
            let rebinding = policy("https://public-mcp.example/mcp", rebinding, &dispatched);
            let first = rebinding
                .call(FetchRequest::get("https://public-mcp.example/.well-known/oauth-authorization-server"))
                .await
                .unwrap();
            assert_eq!(first.status, 200);
            assert_eq!(dispatched.load(Ordering::SeqCst), 1);
            let post = |url: &str| FetchRequest::post(url, b"a=1".to_vec());
            refused(&rebinding, post("https://mixed-auth.example/token"), "mixed-auth.example", "mixed").await;
            refused(&rebinding, post("https://public-mcp.example/token"), "public-mcp.example", "rebound").await;
            assert_eq!(dispatched.load(Ordering::SeqCst), 1);

            // 2. A private enterprise server allows private OAuth hosts but not loopback or link-local.
            let dispatched = Arc::new(AtomicUsize::new(0));
            let enterprise = policy(
                "https://mcp.corp.internal/mcp",
                lookup_from(&[
                    ("mcp.corp.internal", &["10.20.30.40"]),
                    ("sso.corp.internal", &["10.20.30.41"]),
                    ("loopback.corp.internal", &["127.0.0.1"]),
                    ("imds.corp.internal", &["169.254.169.254"]),
                ]),
                &dispatched,
            );
            let sso = enterprise
                .call(FetchRequest::get("https://sso.corp.internal/.well-known/oauth-authorization-server"))
                .await
                .unwrap();
            assert_eq!(sso.status, 200);
            assert_eq!(dispatched.load(Ordering::SeqCst), 1);
            refused(&enterprise, post("https://loopback.corp.internal/token"), "loopback.corp.internal", "loopback")
                .await;
            refused(
                &enterprise,
                FetchRequest::get("https://imds.corp.internal/.well-known/oauth-authorization-server"),
                "imds.corp.internal",
                "imds",
            )
            .await;
            assert_eq!(dispatched.load(Ordering::SeqCst), 1);
        });
    }

    /// ts: MCP fetch policy classifies NAT64 and IPv4-embedded IPv6 addresses consistently for public and private isolation
    #[test]
    fn mcp_fetch_policy_classifies_nat64_and_ipv4_embedded_ipv6_addresses_consistently_for_public_and_private_isolation()
     {
        runtime().block_on(async {
            // 1. A public service (native or NAT64/mapped/compatible) blocks private and ambiguous targets.
            for service in [
                "93.184.216.34",
                "2606:4700:4700::1111",
                "64:ff9b::5db8:d822",
                "64:ff9b::93.184.216.34",
                "0064:ff9b:0:0:0:0:5db8:d822",
                "::ffff:5db8:d822",
                "::93.184.216.34",
            ] {
                for target in [
                    "10.0.0.8",
                    "64:ff9b::a00:8",
                    "64:ff9b::10.0.0.8",
                    "64:ff9b:1:abcd:a:0:800:0",
                    "64:ff9b:1:ab0a:0:8:0:0",
                    "64:ff9b:1:a00:8::",
                    "64:ff9b:1::a00:8",
                    "64:ff9b:1::5db8:d822",
                    "fd00::1",
                ] {
                    let dispatched = Arc::new(AtomicUsize::new(0));
                    let policy = policy(
                        "https://public-nat64.example/mcp",
                        lookup_from(&[("public-nat64.example", &[service]), ("private-oauth.example", &[target])]),
                        &dispatched,
                    );
                    let context = format!("service={service} target={target}");
                    refused(
                        &policy,
                        token_post("https://private-oauth.example/token"),
                        "private-oauth.example",
                        &context,
                    )
                    .await;
                    assert_eq!(dispatched.load(Ordering::SeqCst), 0, "{context} must not dispatch");
                }
            }

            // 2. A public NAT64 service permits NAT64-embedded public targets, refuses mixed answers and
            // a post-latch rebinding.
            let calls = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&calls);
            let lookup: Arc<dyn DnsLookup> = Arc::new(move |host: &str| -> std::io::Result<Vec<IpAddr>> {
                let addresses: Vec<&str> = match host {
                    "public-oauth-nat64.example" => vec!["64:ff9b::5db8:d823"],
                    "mixed-nat64.example" => vec!["64:ff9b::5db8:d822", "64:ff9b::a00:8"],
                    _ if counter.fetch_add(1, Ordering::SeqCst) == 0 => vec!["64:ff9b::5db8:d822"],
                    _ => vec!["64:ff9b::a00:8"],
                };
                Ok(addresses.iter().map(|address| address.parse().unwrap()).collect())
            });
            let dispatched = Arc::new(AtomicUsize::new(0));
            let nat64 = policy("https://public-nat64.example/mcp", lookup, &dispatched);
            for url in [
                "https://public-nat64.example/.well-known/oauth-authorization-server",
                "https://public-oauth-nat64.example/.well-known/oauth-authorization-server",
            ] {
                assert_eq!(nat64.call(FetchRequest::get(url)).await.unwrap().status, 200, "{url}");
            }
            assert_eq!(dispatched.load(Ordering::SeqCst), 2);
            let post = |url: &str| FetchRequest::post(url, b"a=1".to_vec());
            refused(&nat64, post("https://mixed-nat64.example/token"), "mixed-nat64.example", "mixed").await;
            refused(&nat64, post("https://public-nat64.example/token"), "public-nat64.example", "rebound").await;
            assert_eq!(dispatched.load(Ordering::SeqCst), 2);

            // 3. A private service via NAT64 allows private targets but blocks embedded loopback,
            // link-local and 0.0.0.0/8.
            let dispatched = Arc::new(AtomicUsize::new(0));
            let private = policy(
                "https://mcp-nat64.corp.internal/mcp",
                lookup_from(&[
                    ("mcp-nat64.corp.internal", &["64:ff9b::a00:8"]),
                    ("sso-nat64.corp.internal", &["64:ff9b::a00:9"]),
                    ("sso-v4.corp.internal", &["10.0.0.9"]),
                    ("loopback-nat64.corp.internal", &["64:ff9b::7f00:1"]),
                    ("loopback-expanded.corp.internal", &["0064:ff9b:0:0:0:0:7f00:1"]),
                    ("loopback-local-nat64.corp.internal", &["64:ff9b:1::7f00:1"]),
                    ("loopback-local-nat64-64.corp.internal", &["64:ff9b:1:abcd:7f:0:100:0"]),
                    ("private-local-nat64-64.corp.internal", &["64:ff9b:1:abcd:a:0:800:0"]),
                    ("loopback-6to4.corp.internal", &["2002:7f00:1::1"]),
                    ("imds-nat64.corp.internal", &["64:ff9b::a9fe:a9fe"]),
                    ("zero-nat64.corp.internal", &["64:ff9b::1"]),
                ]),
                &dispatched,
            );
            for url in [
                "https://sso-nat64.corp.internal/.well-known/oauth-authorization-server",
                "https://sso-v4.corp.internal/.well-known/oauth-authorization-server",
            ] {
                assert_eq!(private.call(FetchRequest::get(url)).await.unwrap().status, 200, "{url}");
            }
            assert_eq!(dispatched.load(Ordering::SeqCst), 2);
            for blocked in [
                "loopback-nat64.corp.internal",
                "loopback-expanded.corp.internal",
                "loopback-local-nat64.corp.internal",
                "loopback-local-nat64-64.corp.internal",
                "private-local-nat64-64.corp.internal",
                "loopback-6to4.corp.internal",
                "imds-nat64.corp.internal",
                "zero-nat64.corp.internal",
            ] {
                refused(&private, post(&format!("https://{blocked}/token")), blocked, blocked).await;
            }
            assert_eq!(dispatched.load(Ordering::SeqCst), 2);
        });
    }
}

mod issuer_bound_flow {
    //! The four sign-in-flow cases that need the OAuth-wired transport: discovery, the issuer bound
    //! before the browser opens, the callback `iss` policy, and the metadata-document override.

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::time::Duration;

    use aiden_core::RandomIds;
    use aiden_json::Value;
    use aiden_mcp_oauth::client::discover_mcp_oauth;
    use aiden_mcp_oauth::client::{CodeExchangeRequest, DiscoveryOptions, exchange_code};
    use aiden_mcp_oauth::http::{HttpRequest, HttpResponse, TRANSPORT_LIMIT_EXCEEDED};
    use aiden_mcp_oauth::metadata::{MetadataOverrideOptions, load_mcp_oauth_metadata_override};
    use aiden_mcp_oauth::session::{
        CallbackResult, ClientInformation, McpOAuthAuthorizationFlow, McpOAuthSession, mcp_authorization_binding,
        mcp_scope_tokens, session_for_fresh_mcp_authorization,
    };
    use url::Url;

    use crate::support::{ClosureHttp, value};

    const SERVICE: &str = "https://mcp.example.test/mcp";

    fn json_ok(body: Value) -> HttpResponse {
        HttpResponse::json(200, &aiden_json::to_string(&body))
    }

    fn callback(flow: &McpOAuthAuthorizationFlow, code: &str, iss: &str) -> Url {
        let mut url = Url::parse(&format!("http://127.0.0.1:49152/callback?code={code}&state={}", flow.state))
            .expect("callback URL");
        url.query_pairs_mut().append_pair("iss", iss);
        url
    }

    /// ts: OAuth discovery and token exchange use the issuer bound before the browser opens
    #[test]
    fn oauth_discovery_and_token_exchange_use_the_issuer_bound_before_the_browser_opens() {
        let exchanged = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&exchanged);
        let http = ClosureHttp(move |request: &HttpRequest| {
            if request.url.contains("oauth-protected-resource") {
                return Ok(json_ok(aiden_json::json!({
                    "resource": SERVICE,
                    "authorization_servers": ["https://accounts.example.test"],
                })));
            }
            if request.url.contains("oauth-authorization-server") {
                return Ok(json_ok(aiden_json::json!({
                    "issuer": "https://accounts.example.test",
                    "authorization_endpoint": "https://accounts.example.test/authorize",
                    "token_endpoint": "https://accounts.example.test/token",
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                    "authorization_response_iss_parameter_supported": true,
                })));
            }
            if request.url == "https://accounts.example.test/token" {
                counter.fetch_add(1, Ordering::SeqCst);
                let body = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
                assert!(body.contains("code=trusted-code"), "{body}");
                return Ok(json_ok(aiden_json::json!({"access_token": "new-token", "token_type": "Bearer"})));
            }
            panic!("unexpected OAuth request {}", request.url);
        });
        let headers = BTreeMap::new();
        let state = discover_mcp_oauth(
            &http,
            &DiscoveryOptions {
                service_url: SERVICE,
                service_headers: headers.clone(),
                metadata_url: None,
                resource_metadata_url: None,
                timeout: Duration::from_secs(5),
                is_current: None,
            },
        )
        .expect("discovery");
        assert_eq!(state.authorization_server_url, "https://accounts.example.test");
        let mut flow = McpOAuthAuthorizationFlow::new(Some(SERVICE), &RandomIds);
        flow.save_discovery(&state).expect("the issuer is accepted");
        let url = aiden_mcp_oauth::client::authorization_request_url(
            "https://accounts.example.test/authorize",
            "registered-client",
            "http://127.0.0.1:49152/callback",
            &flow.state,
            "challenge",
            Some("files.read"),
            SERVICE,
        )
        .expect("authorization URL");
        let browser = flow.authorization_url(&url, Some("files.write")).expect("the browser URL");
        let mut scopes = mcp_scope_tokens(&[browser
            .query_pairs()
            .find(|(name, _)| name == "scope")
            .map(|(_, value)| value.into_owned())
            .as_deref()]);
        scopes.sort();
        assert_eq!(scopes, vec!["files.read".to_owned(), "files.write".to_owned()]);
        assert!(
            flow.callback(&callback(&flow, "trusted-code", "https://wrong.example.test")).is_err(),
            "a wrong issuer is refused"
        );
        assert_eq!(exchanged.load(Ordering::SeqCst), 0);
        let accepted =
            flow.callback(&callback(&flow, "trusted-code", "https://accounts.example.test")).expect("accepted");
        let CallbackResult::Code(code) = accepted else { panic!("expected a code") };
        assert_eq!(code, "trusted-code");
        let exchange = flow.code_exchange(&code);
        let client = ClientInformation::new("registered-client");
        let tokens = exchange_code(
            &http,
            "https://accounts.example.test/token",
            &client,
            &[],
            &CodeExchangeRequest {
                code: &exchange.authorization_code,
                redirect_uri: "http://127.0.0.1:49152/callback",
                verifier: "verifier",
                resource: SERVICE,
            },
            Duration::from_secs(5),
        )
        .expect("the exchange");
        assert_eq!(tokens.access_token, "new-token");
        assert_eq!(exchanged.load(Ordering::SeqCst), 1);
    }

    /// ts: a root issuer without trailing slash matches the root fallback, and the callback issuer agrees
    #[test]
    fn a_root_issuer_without_trailing_slash_matches_the_root_fallback_and_the_callback_issuer_agrees() {
        let http = ClosureHttp(|request: &HttpRequest| {
            if request.url.contains("oauth-protected-resource") {
                return Ok(HttpResponse::json(404, "{}"));
            }
            Ok(json_ok(aiden_json::json!({
                "issuer": "https://mcp.example.test",
                "authorization_endpoint": "https://mcp.example.test/authorize",
                "token_endpoint": "https://mcp.example.test/token",
                "response_types_supported": ["code"],
                "code_challenge_methods_supported": ["S256"],
                "authorization_response_iss_parameter_supported": true,
            })))
        });
        let headers = BTreeMap::new();
        let state = discover_mcp_oauth(
            &http,
            &DiscoveryOptions {
                service_url: SERVICE,
                service_headers: headers.clone(),
                metadata_url: None,
                resource_metadata_url: None,
                timeout: Duration::from_secs(5),
                is_current: None,
            },
        )
        .expect("the root issuer was accepted");
        assert_eq!(state.authorization_server_url, "https://mcp.example.test/");
        let mut flow = McpOAuthAuthorizationFlow::new(Some(SERVICE), &RandomIds);
        flow.save_discovery(&state).expect("accepted");
        let url = aiden_mcp_oauth::client::authorization_request_url(
            "https://mcp.example.test/authorize",
            "registered",
            "http://127.0.0.1:49152/callback",
            &flow.state,
            "challenge",
            None,
            SERVICE,
        )
        .expect("authorization URL");
        flow.authorization_url(&url, None).expect("the browser URL");
        for iss in ["https://mcp.example.test/other", "https://mcp.example.test//"] {
            assert!(flow.callback(&callback(&flow, "c", iss)).is_err(), "{iss} is refused");
        }
        let CallbackResult::Code(code) =
            flow.callback(&callback(&flow, "accepted", "https://mcp.example.test")).expect("accepted")
        else {
            panic!("expected a code")
        };
        assert_eq!(code, "accepted");
        // A tenant path issuer stays exact.
        let mut tenant = McpOAuthAuthorizationFlow::new(None, &RandomIds);
        let mismatch = aiden_mcp_oauth::metadata::DiscoveryState {
            authorization_server_url: "https://login.example.test/tenant/".to_owned(),
            authorization_server_metadata: Some(
                aiden_mcp_oauth::client::parse_authorization_server_metadata(&value(
                    r#"{"issuer":"https://login.example.test/tenant","authorization_endpoint":"https://login.example.test/a","token_endpoint":"https://login.example.test/t","response_types_supported":["code"]}"#,
                ))
                .expect("metadata"),
            ),
            resource_metadata_url: None,
            resource_metadata: None,
            extra: aiden_json::Object::new(),
        };
        assert!(tenant.save_discovery(&mismatch).is_err(), "path issuers stay exact");
    }

    /// ts: real MCP transport ${oidc ? "OIDC fallback" : "OAuth discovery"} ${issuerMismatch ? "rejects an inconsistent issuer before consent" : "preserves mandatory callback issuer policy"}
    #[test]
    fn real_mcp_transport_selects_the_document_and_issuer_policy() {
        for oidc in [false, true] {
            for issuer_mismatch in [false, true] {
                let requested = Arc::new(Mutex::new(Vec::<String>::new()));
                let seen = Arc::clone(&requested);
                let exchanges = Arc::new(AtomicUsize::new(0));
                let exchanged = Arc::clone(&exchanges);
                let http = ClosureHttp(move |request: &HttpRequest| {
                    let url = Url::parse(&request.url).expect("URL");
                    seen.lock().unwrap_or_else(PoisonError::into_inner).push(url.path().to_owned());
                    if url.path() == "/mcp" {
                        return Ok(HttpResponse::json(401, "{}"));
                    }
                    if url.path().contains("oauth-protected-resource") {
                        return Ok(json_ok(aiden_json::json!({
                            "resource": "https://resource.example.test/mcp",
                            "authorization_servers": ["https://identity.example.test/tenant"],
                        })));
                    }
                    if oidc && url.path().contains("oauth-authorization-server") {
                        return Ok(HttpResponse::json(404, "{}"));
                    }
                    if url.path().contains("/.well-known/") {
                        let issuer = if issuer_mismatch {
                            "https://identity.example.test/tenant/other"
                        } else {
                            "https://identity.example.test/tenant"
                        };
                        let mut metadata = aiden_json::json!({
                            "issuer": issuer,
                            "authorization_endpoint": "https://identity.example.test/authorize",
                            "token_endpoint": "https://identity.example.test/token",
                            "response_types_supported": ["code"],
                            "code_challenge_methods_supported": ["S256"],
                            "authorization_response_iss_parameter_supported": true,
                        });
                        if oidc && let Value::Object(object) = &mut metadata {
                            object.insert("jwks_uri".to_owned(), Value::from("https://identity.example.test/jwks"));
                            object.insert(
                                "subject_types_supported".to_owned(),
                                Value::Array(vec![Value::from("public")]),
                            );
                            object.insert(
                                "id_token_signing_alg_values_supported".to_owned(),
                                Value::Array(vec![Value::from("RS256")]),
                            );
                        }
                        return Ok(json_ok(metadata));
                    }
                    if url.path() == "/token" {
                        exchanged.fetch_add(1, Ordering::SeqCst);
                        return Ok(json_ok(aiden_json::json!({"access_token": "token", "token_type": "Bearer"})));
                    }
                    panic!("Unexpected request {}", request.url);
                });
                // The transport's 401 is what starts discovery.
                let headers = BTreeMap::new();
                let outcome = discover_mcp_oauth(
                    &http,
                    &DiscoveryOptions {
                        service_url: "https://resource.example.test/mcp",
                        service_headers: headers.clone(),
                        metadata_url: None,
                        resource_metadata_url: None,
                        timeout: Duration::from_secs(5),
                        is_current: None,
                    },
                );
                let requested = requested.lock().unwrap_or_else(PoisonError::into_inner).clone();
                assert_eq!(
                    requested.iter().any(|path| path.contains("openid-configuration")),
                    oidc,
                    "OIDC fallback: {requested:?}"
                );
                if issuer_mismatch {
                    let error = outcome.expect_err("an inconsistent issuer is refused before consent");
                    assert!(error.message().contains("issuer"), "{}", error.message());
                    assert_eq!(exchanges.load(Ordering::SeqCst), 0);
                    continue;
                }
                let mut state = outcome.expect("discovery");
                assert_eq!(state.authorization_server_url, "https://identity.example.test/tenant");
                // The OIDC issuer-parameter extension survives metadata parsing.
                let mut flow = McpOAuthAuthorizationFlow::new(Some("https://resource.example.test/mcp"), &RandomIds);
                state.authorization_server_metadata.as_mut().expect("metadata");
                flow.save_discovery(&state).expect("accepted");
                let url = aiden_mcp_oauth::client::authorization_request_url(
                    "https://identity.example.test/authorize",
                    "registered-client",
                    "http://127.0.0.1:49152/callback",
                    &flow.state,
                    "challenge",
                    None,
                    "https://resource.example.test/mcp",
                )
                .expect("authorization URL");
                let browser = flow.authorization_url(&url, None).expect("the browser URL");
                assert_eq!(browser.host_str(), Some("identity.example.test"));
                let expected = "https://identity.example.test/tenant";
                let without_iss =
                    Url::parse(&format!("http://127.0.0.1:49152/callback?code=trusted&state={}", flow.state))
                        .expect("callback URL");
                assert!(flow.callback(&without_iss).is_err(), "the issuer parameter must accompany the code");
                assert!(flow.callback(&callback(&flow, "trusted", &format!("{expected}/"))).is_err());
                let CallbackResult::Code(code) =
                    flow.callback(&callback(&flow, "trusted", expected)).expect("accepted")
                else {
                    panic!("expected a code")
                };
                let client = ClientInformation::new("registered-client");
                exchange_code(
                    &http,
                    "https://identity.example.test/token",
                    &client,
                    &[],
                    &CodeExchangeRequest {
                        code: &code,
                        redirect_uri: "http://127.0.0.1:49152/callback",
                        verifier: "verifier",
                        resource: "https://resource.example.test/mcp",
                    },
                    Duration::from_secs(5),
                )
                .expect("the exchange");
                assert_eq!(exchanges.load(Ordering::SeqCst), 1);
            }
        }
    }

    /// ts: OAuth metadata overrides reject oversized, insecure and stale discovery before browser use
    #[test]
    fn oauth_metadata_overrides_reject_oversized_insecure_and_stale_discovery_before_browser_use() {
        let headers = BTreeMap::new();
        let oversized = ClosureHttp(|_request: &HttpRequest| {
            Ok(HttpResponse { status: 200, headers: Vec::new(), body: b"{}".to_vec(), truncated: true })
        });
        let error = load_mcp_oauth_metadata_override(
            &oversized,
            "https://identity.test/config",
            &MetadataOverrideOptions {
                service_url: "https://service.test/mcp",
                service_headers: &headers,
                timeout: Duration::from_secs(5),
                is_current: None,
            },
        )
        .expect_err("oversized");
        assert!(error.message().contains(TRANSPORT_LIMIT_EXCEEDED), "{}", error.message());
        let insecure = ClosureHttp(|_request: &HttpRequest| {
            Ok(json_ok(aiden_json::json!({
                "issuer": "https://identity.test",
                "authorization_endpoint": "http://remote.test/login",
                "token_endpoint": "https://identity.test/token",
                "response_types_supported": ["code"],
            })))
        });
        let error = load_mcp_oauth_metadata_override(
            &insecure,
            "https://identity.test/config",
            &MetadataOverrideOptions {
                service_url: "https://service.test/mcp",
                service_headers: &headers,
                timeout: Duration::from_secs(5),
                is_current: None,
            },
        )
        .expect_err("plaintext remote endpoint");
        assert!(error.message().contains("HTTPS"), "{}", error.message());
        let current = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let flag = Arc::clone(&current);
        let stale = ClosureHttp(move |_request: &HttpRequest| {
            flag.store(false, Ordering::SeqCst);
            Ok(json_ok(aiden_json::json!({})))
        });
        let current_check = Arc::new(true);
        let is_current = {
            let check = Arc::clone(&current_check);
            let current = Arc::clone(&current);
            move || current.load(Ordering::SeqCst) && *check
        };
        let error = load_mcp_oauth_metadata_override(
            &stale,
            "https://identity.test/config",
            &MetadataOverrideOptions {
                service_url: "https://service.test/mcp",
                service_headers: &headers,
                timeout: Duration::from_secs(5),
                is_current: Some(&is_current),
            },
        )
        .expect_err("stale");
        assert!(error.message().contains("no longer current"), "{}", error.message());
        let old_binding = mcp_authorization_binding("https://service.test/mcp", None, None).expect("binding");
        let new_binding =
            mcp_authorization_binding("https://service.test/mcp", Some("https://identity.test/config"), None)
                .expect("binding");
        assert_ne!(old_binding, new_binding);
        let seeded = McpOAuthSession {
            tokens: Some(aiden_mcp_oauth::session::OAuthTokens::bearer("old")).map(|mut tokens| {
                tokens.scope = Some("secret.scope".to_owned());
                tokens
            }),
            ..McpOAuthSession::bound(old_binding.clone())
        };
        let fresh = session_for_fresh_mcp_authorization(&seeded, &new_binding);
        assert_eq!(fresh.authorization_binding.as_deref(), Some(new_binding.as_str()));
        assert!(fresh.tokens.is_none());
        assert!(fresh.granted_scope.is_none());
        assert_ne!(
            new_binding,
            mcp_authorization_binding(
                "https://service.test/mcp",
                Some("https://identity.test/config"),
                Some("Different client")
            )
            .expect("binding")
        );
    }

    /// ts: configured OAuth metadata bypasses a wrong advertised issuer without changing resource or callback binding
    #[test]
    fn configured_oauth_metadata_bypasses_a_wrong_advertised_issuer_without_changing_resource_or_callback_binding() {
        let requests = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = Arc::clone(&requests);
        let config_headers = Arc::new(Mutex::new(Vec::<bool>::new()));
        let headers_seen = Arc::clone(&config_headers);
        let exchanges = Arc::new(AtomicUsize::new(0));
        let exchanged = Arc::clone(&exchanges);
        let http = ClosureHttp(move |request: &HttpRequest| {
            seen.lock().unwrap_or_else(PoisonError::into_inner).push(request.url.clone());
            if request.url == "https://identity.test/config" {
                headers_seen
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(request.headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("x-service-secret")));
                return Ok(json_ok(aiden_json::json!({
                    "issuer": "https://identity.test",
                    "authorization_endpoint": "https://identity.test/authorize",
                    "token_endpoint": "https://identity.test/token",
                    "response_types_supported": ["code"],
                    "code_challenge_methods_supported": ["S256"],
                    "authorization_response_iss_parameter_supported": true,
                })));
            }
            if request.url.contains("oauth-protected-resource") {
                return Ok(json_ok(aiden_json::json!({
                    "resource": "https://service.test/mcp",
                    "authorization_servers": ["https://wrong.test"],
                    "scopes_supported": ["files.read"],
                })));
            }
            if request.url == "https://identity.test/token" {
                exchanged.fetch_add(1, Ordering::SeqCst);
                let body = String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()).into_owned();
                assert!(body.contains("resource=https%3A%2F%2Fservice.test%2Fmcp"), "{body}");
                assert!(body.contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A41390%2Fcallback"), "{body}");
                return Ok(json_ok(aiden_json::json!({"access_token": "new", "token_type": "Bearer"})));
            }
            panic!("Unexpected request {}", request.url);
        });
        let mut service_headers = BTreeMap::new();
        service_headers.insert("X-Service-Secret".to_owned(), "secret".to_owned());
        let state = load_mcp_oauth_metadata_override(
            &http,
            "https://identity.test/config",
            &MetadataOverrideOptions {
                service_url: "https://service.test/mcp",
                service_headers: &service_headers,
                timeout: Duration::from_secs(5),
                is_current: None,
            },
        )
        .expect("the configured metadata");
        assert_eq!(state.authorization_server_url, "https://identity.test");
        let mut flow = McpOAuthAuthorizationFlow::new(Some("https://service.test/mcp"), &RandomIds);
        flow.save_discovery(&state).expect("the wrong advertised issuer was bypassed");
        let scope = mcp_scope_tokens(&[Some("files.old"), Some("files.read")]).join(" ");
        let url = aiden_mcp_oauth::client::authorization_request_url(
            "https://identity.test/authorize",
            "registered",
            "http://127.0.0.1:41390/callback",
            &flow.state,
            "challenge",
            Some(&scope),
            "https://service.test/mcp",
        )
        .expect("authorization URL");
        let browser = flow.authorization_url(&url, Some("files.old")).expect("the browser URL");
        assert_eq!(browser.origin().ascii_serialization(), "https://identity.test");
        let mut scopes = mcp_scope_tokens(&[browser
            .query_pairs()
            .find(|(name, _)| name == "scope")
            .map(|(_, value)| value.into_owned())
            .as_deref()]);
        scopes.sort();
        assert_eq!(scopes, vec!["files.old".to_owned(), "files.read".to_owned()]);
        assert!(flow.callback(&callback(&flow, "code", "https://wrong.test")).is_err());
        let CallbackResult::Code(code) =
            flow.callback(&callback(&flow, "code", "https://identity.test")).expect("accepted")
        else {
            panic!("expected a code")
        };
        let client = ClientInformation::new("registered");
        exchange_code(
            &http,
            "https://identity.test/token",
            &client,
            &[],
            &CodeExchangeRequest {
                code: &code,
                redirect_uri: "http://127.0.0.1:41390/callback",
                verifier: "verifier",
                resource: "https://service.test/mcp",
            },
            Duration::from_secs(5),
        )
        .expect("the exchange");
        let requests = requests.lock().unwrap_or_else(PoisonError::into_inner).clone();
        assert_eq!(requests.iter().filter(|url| *url == "https://identity.test/config").count(), 1);
        assert!(requests.iter().all(|url| !url.contains("wrong.test")), "{requests:?}");
        assert_eq!(
            *config_headers.lock().unwrap_or_else(PoisonError::into_inner),
            vec![false],
            "configured headers never leave the service origin"
        );
        assert_eq!(exchanges.load(Ordering::SeqCst), 1);
    }
}

mod transport_hook_and_parsers {
    //! The five remaining cases: the parsers' tolerance, the transport's OAuth hook after a 401/403,
    //! and the step-up scope a challenge records.

    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use aiden_core::{RandomIds, SystemClock};
    use aiden_json::Value;
    use aiden_mcp::fetch_policy::{FetchHeaders, FetchRequest, FetchResponse, FetchSend, McpFetch};
    use aiden_mcp::http_transport::{AuthChallenge, HttpAuthProvider, McpHttpTransport};
    use aiden_mcp::rpc::{CallOptions, McpClient, McpError, McpFuture, McpRequester};
    use aiden_mcp::server::{McpServer, McpTransport};
    use aiden_mcp_oauth::client::{McpOAuthClientMetadata, parse_authorization_server_metadata, register_client};
    use aiden_mcp_oauth::hook::McpOAuthAuthProvider;
    use aiden_mcp_oauth::http::{HttpRequest, HttpResponse};
    use aiden_mcp_oauth::operation::McpOAuthOperationGate;
    use aiden_mcp_oauth::provider::{
        McpOAuthLoopbackConfig, McpOAuthProviderMode, McpOAuthRuntime, McpOAuthStatusSink, RefreshLocks,
    };
    use aiden_mcp_oauth::session::{clear_mcp_step_up_scope, mcp_interactive_authorization_scope};
    use aiden_mcp_oauth::store::{McpOAuthSessionSource, McpOAuthSessionStore, McpOAuthStoreError};

    use crate::support::{ClosureHttp, value};

    fn metadata(text: &str) -> Option<aiden_mcp_oauth::metadata::AuthorizationServerMetadata> {
        parse_authorization_server_metadata(&value(text))
    }

    /// ts: Pi's parsers accept null and empty optional members in metadata and registration responses
    #[test]
    fn pis_parsers_accept_null_and_empty_optional_members_in_metadata_and_registration_responses() {
        let parsed = metadata(
            r#"{"issuer":"https://login.example.test","authorization_endpoint":"https://login.example.test/authorize","token_endpoint":"https://login.example.test/token","response_types_supported":["code"],"scopes_supported":null,"service_documentation":"","op_policy_uri":null,"revocation_endpoint":"","registration_endpoint":"https://login.example.test/register"}"#,
        )
        .expect("null and empty optional members are tolerated");
        assert_eq!(parsed.registration_endpoint.as_deref(), Some("https://login.example.test/register"));
        let registrations = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&registrations);
        let http = ClosureHttp(move |request: &HttpRequest| {
            assert_eq!(request.method, aiden_mcp_oauth::http::HttpMethod::Post);
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(HttpResponse::json(
                201,
                r#"{"client_id":"dcr-client","redirect_uris":["http://127.0.0.1:49152/callback"],"client_secret":null,"client_secret_expires_at":null,"client_uri":"","logo_uri":null,"scope":"","software_version":null}"#,
            ))
        });
        let metadata_document = McpOAuthClientMetadata::new(None, "http://127.0.0.1:49152/callback");
        let client =
            register_client(&http, "https://login.example.test/register", &metadata_document, Duration::from_secs(5))
                .expect("a null secret is no secret");
        assert_eq!(client.client_id, "dcr-client");
        assert_eq!(client.client_secret, None);
        assert!(client.client_secret_expires_at.is_none());
        assert_eq!(registrations.load(Ordering::SeqCst), 1, "registration proceeds to the consent page");
        let url = aiden_mcp_oauth::client::authorization_request_url(
            "https://login.example.test/authorize",
            &client.client_id,
            "http://127.0.0.1:49152/callback",
            "state",
            "challenge",
            None,
            "https://mcp.example.test/mcp",
        )
        .expect("the consent page URL");
        assert_eq!(
            url.query_pairs().find(|(name, _)| name == "client_id").map(|(_, value)| value.into_owned()),
            Some("dcr-client".to_owned())
        );
    }

    /// ts: required registration and metadata members stay strict when null or empty
    #[test]
    fn required_registration_and_metadata_members_stay_strict_when_null_or_empty() {
        assert!(metadata(r#"{"issuer":null,"authorization_endpoint":"https://login.example.test/a","token_endpoint":"https://login.example.test/t","response_types_supported":["code"]}"#).is_none());
        assert!(metadata(r#"{"issuer":"","authorization_endpoint":"https://login.example.test/a","token_endpoint":"https://login.example.test/t","response_types_supported":["code"]}"#).is_none());
        assert!(metadata(r#"{"issuer":"https://login.example.test","authorization_endpoint":null,"token_endpoint":"https://login.example.test/t","response_types_supported":["code"]}"#).is_none());
        assert!(metadata(r#"{"issuer":"https://login.example.test","authorization_endpoint":"https://login.example.test/a","token_endpoint":"https://login.example.test/t","response_types_supported":null}"#).is_none());
        let http = ClosureHttp(|_request: &HttpRequest| {
            Ok(HttpResponse::json(201, r#"{"client_id":null,"redirect_uris":["http://127.0.0.1:49152/callback"]}"#))
        });
        let metadata_document = McpOAuthClientMetadata::new(None, "http://127.0.0.1:49152/callback");
        assert!(
            register_client(&http, "https://login.example.test/register", &metadata_document, Duration::from_secs(5))
                .is_err(),
            "a null client_id is no registration"
        );
    }

    /// A provider that hands out "narrow" and reports the sign-in a step-up needs.
    struct NarrowToken;

    impl HttpAuthProvider for NarrowToken {
        fn token(&self) -> Result<Option<String>, McpError> {
            Ok(Some("narrow".to_owned()))
        }

        fn on_unauthorized(&self, challenge: &AuthChallenge) -> Result<(), McpError> {
            Err(McpError::auth_required(Some(challenge.status)).with_message("This MCP server needs sign-in."))
        }
    }

    fn json_reply(value: Value) -> HttpResponse {
        HttpResponse::json(200, &aiden_json::to_string(&value))
    }

    /// ts: a background 403 insufficient_scope challenge is requested by the next interactive authorization
    #[test]
    fn a_background_403_insufficient_scope_challenge_is_requested_by_the_next_interactive_authorization() {
        // A loopback service keeps the scripted fetch off the resolver (the fake is the network).
        const SERVICE: &str = "http://127.0.0.1:9/mcp";
        clear_mcp_step_up_scope(Some(SERVICE));
        struct StepUpFetch;
        impl McpFetch for StepUpFetch {
            fn fetch<'a>(&'a self, request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
                Box::pin(async move {
                    if request.method == "GET" {
                        return Ok(FetchResponse::empty(405));
                    }
                    let message =
                        aiden_json::parse(&String::from_utf8_lossy(request.body.as_deref().unwrap_or_default()))
                            .unwrap_or(Value::Null);
                    if message.get("method").and_then(Value::as_str) == Some("tools/call") {
                        return Ok(FetchResponse::empty(403).header(
                            "www-authenticate",
                            "Bearer error=\"insufficient_scope\", scope=\"files.read files.write\"",
                        ));
                    }
                    if message.get("id").is_none() {
                        return Ok(FetchResponse::empty(202));
                    }
                    Ok(FetchResponse::bytes(
                        200,
                        aiden_json::to_string(&aiden_json::json!({
                            "jsonrpc": "2.0",
                            "id": message.get("id").cloned().unwrap_or(Value::Null),
                            "result": {"protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": {"name": "s", "version": "1"}},
                        })),
                    ))
                })
            }

            fn pins_sockets(&self) -> bool {
                true
            }
        }
        // The production OAuth policy records the challenge (`createMcpFetchPolicy` always does).
        let server = McpServer { url: Some(SERVICE.to_owned()), ..McpServer::default() };
        let policy = aiden_mcp_oauth::hook::mcp_oauth_fetch_policy_over(&server, SERVICE, Arc::new(StepUpFetch))
            .expect("policy");
        let transport = McpHttpTransport::with_auth(SERVICE, policy, Arc::new(NarrowToken));
        let client = Arc::new(McpClient::new("step-up", "1"));
        let outcome = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            client.connect(transport).await?;
            client
                .request(
                    "tools/call",
                    Some(aiden_json::json!({"name": "write", "arguments": {}})),
                    CallOptions::default(),
                )
                .await
        });
        let error = outcome.expect_err("the step-up needs sign-in").message().to_owned();
        assert!(error.contains("sign-in"), "{error}");
        let scope =
            mcp_interactive_authorization_scope(Some(SERVICE), Some("files.read offline_access")).expect("a scope");
        let mut scopes = aiden_mcp_oauth::session::mcp_scope_tokens(&[Some(scope.as_str())]);
        scopes.sort();
        assert_eq!(scopes, vec!["files.read".to_owned(), "files.write".to_owned(), "offline_access".to_owned()]);
        clear_mcp_step_up_scope(Some(SERVICE));
        assert_eq!(
            mcp_interactive_authorization_scope(Some(SERVICE), Some("files.read")),
            Some("files.read".to_owned())
        );
    }

    /// ts: a 403 insufficient_scope on another path of the service origin is remembered for the server
    #[test]
    fn a_403_insufficient_scope_on_another_path_of_the_service_origin_is_remembered_for_the_server() {
        const SERVICE: &str = "https://sse-step-up.example.test/sse";
        clear_mcp_step_up_scope(Some(SERVICE));
        struct Forbidden;
        impl McpFetch for Forbidden {
            fn fetch<'a>(&'a self, _request: FetchSend) -> McpFuture<'a, Result<FetchResponse, McpError>> {
                Box::pin(async {
                    Ok(FetchResponse::empty(403)
                        .header("www-authenticate", "Bearer error=\"insufficient_scope\", scope=\"mail.send\""))
                })
            }
        }
        let server = McpServer { url: Some(SERVICE.to_owned()), ..McpServer::default() };
        let policy =
            aiden_mcp_oauth::hook::mcp_oauth_fetch_policy_over(&server, SERVICE, Arc::new(Forbidden)).expect("policy");
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut request = FetchRequest::post(
            "https://sse-step-up.example.test/messages?sessionId=abc",
            aiden_json::to_string(
                &aiden_json::json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "send", "arguments": {}}}),
            ),
        );
        request.headers = FetchHeaders::from_pairs([("content-type", "application/json")]);
        let response = runtime.block_on(policy.call(request)).expect("403");
        assert_eq!(response.status, 403);
        let mut scopes = aiden_mcp_oauth::session::mcp_scope_tokens(&[mcp_interactive_authorization_scope(
            Some(SERVICE),
            Some("mail.read"),
        )
        .as_deref()]);
        scopes.sort();
        assert_eq!(scopes, vec!["mail.read".to_owned(), "mail.send".to_owned()]);
        clear_mcp_step_up_scope(Some(SERVICE));
        // A non-MCP request on the same origin (an OAuth form POST) records nothing.
        let mut form = FetchRequest::post("https://sse-step-up.example.test/token", "grant_type=refresh_token");
        form.headers = FetchHeaders::from_pairs([("content-type", "application/x-www-form-urlencoded")]);
        runtime.block_on(policy.call(form)).expect("403");
        assert_eq!(mcp_interactive_authorization_scope(Some(SERVICE), Some("mail.read")), Some("mail.read".to_owned()));
    }

    #[derive(Default)]
    struct EmptyStore;

    impl McpOAuthSessionSource for EmptyStore {
        fn read_map(&self) -> Result<BTreeMap<String, String>, McpOAuthStoreError> {
            Ok(BTreeMap::new())
        }

        fn decrypt(&self, _ciphertext: &str) -> Result<aiden_mcp_oauth::session::McpOAuthSession, McpOAuthStoreError> {
            Ok(aiden_mcp_oauth::session::McpOAuthSession::default())
        }
    }

    impl McpOAuthSessionStore for EmptyStore {
        fn get(
            &self,
            _server_id: &str,
            _is_current: &dyn Fn() -> bool,
        ) -> Result<aiden_mcp_oauth::session::McpOAuthSession, McpOAuthStoreError> {
            Ok(aiden_mcp_oauth::session::McpOAuthSession::default())
        }

        fn set(
            &self,
            _server_id: &str,
            _session: &aiden_mcp_oauth::session::McpOAuthSession,
            _is_current: &dyn Fn() -> bool,
        ) -> Result<(), McpOAuthStoreError> {
            Ok(())
        }

        fn clear(&self, _server_id: &str, _is_current: &dyn Fn() -> bool) -> Result<(), McpOAuthStoreError> {
            Ok(())
        }
    }

    struct NoStatus;

    impl McpOAuthStatusSink for NoStatus {
        fn clear_auth_failure(&self, _server_id: &str) {}
        fn auth_failure(&self, _server_id: &str, _reason: aiden_mcp_oauth::provider::AuthFailureReason) {}
        fn background_sign_in_required(&self, _server_id: &str, _had_stored_sign_in: bool) {}
    }

    /// ts: remote MCP transport rejects untrusted WWW-Authenticate resource_metadata URLs before discovery across interactive and refresh flows
    #[test]
    fn remote_mcp_transport_rejects_untrusted_www_authenticate_resource_metadata_urls_before_discovery_across_interactive_and_refresh_flows()
     {
        const SERVICE: &str = "https://remote-mcp.example/mcp";
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let http = ClosureHttp(move |_request: &HttpRequest| {
            counter.fetch_add(1, Ordering::SeqCst);
            Ok(json_reply(aiden_json::json!({})))
        });
        let runtime = Arc::new(McpOAuthRuntime {
            store: Arc::new(EmptyStore),
            gate: Arc::new(McpOAuthOperationGate::new()),
            status: Arc::new(NoStatus),
            http: Arc::new(http),
            ids: Arc::new(RandomIds),
            clock: Arc::new(SystemClock::new()),
            open_browser: Arc::new(|_url: &str| Ok(())),
            connection: Arc::new(aiden_mcp_oauth::provider::NoConnectionPorts),
            client_version: "0.0.0-test".to_owned(),
            loopback: McpOAuthLoopbackConfig::default(),
            client_metadata_url: None,
            refresh_locks: Arc::new(RefreshLocks::default()),
            publish: Arc::new(|_server_id, operation| operation()),
        });
        let server = McpServer {
            id: "custom-remote".to_owned(),
            name: "Remote".to_owned(),
            transport: McpTransport::Http,
            command: None,
            args: Vec::new(),
            env: BTreeMap::new(),
            url: Some(SERVICE.to_owned()),
            headers: BTreeMap::new(),
            oauth: true,
            auth_server_metadata_url: None,
            oauth_client_id: None,
            oauth_client_secret: None,
            enabled: true,
            exposure: aiden_mcp::exposure::McpExposure::Auto,
            ..McpServer::default()
        };
        // A refresh flow (background provider).
        let background = Arc::new(
            aiden_mcp_oauth::provider::background_provider(Arc::clone(&runtime), &server, None).expect("provider"),
        );
        // An interactive flow (its own operation).
        let operation = runtime.gate.begin(&server.id).expect("an operation");
        let interactive = Arc::new(aiden_mcp_oauth::provider::McpOAuthProvider::new(
            aiden_mcp_oauth::provider::McpOAuthProviderOptions {
                runtime: Arc::clone(&runtime),
                server: Some(server.clone()),
                server_id: server.id.clone(),
                binding: aiden_mcp_oauth::identity::mcp_oauth_binding_for_server(&server).expect("binding"),
                operation: Some(operation.clone()),
                generation: None,
                mode: McpOAuthProviderMode::Interactive,
                identity: aiden_mcp_oauth::identity::mcp_oauth_client_identity(&server),
                transaction: None,
                authorization: None,
                redirect_uri: None,
                is_current: None,
                observe_tokens: None,
            },
        ));
        for provider in [background, interactive] {
            let hook = McpOAuthAuthProvider::new(provider);
            for untrusted in [
                "Bearer resource_metadata=\"http://127.0.0.1:9/metadata\"",
                "Bearer resource_metadata=\"https://user:secret@remote-auth.example/metadata\"",
                "Bearer resource_metadata=\"http://remote-auth.example/metadata\"",
            ] {
                let error = HttpAuthProvider::on_unauthorized(
                    &hook,
                    &AuthChallenge {
                        status: 401,
                        www_authenticate: Some(untrusted.to_owned()),
                        service_url: SERVICE.to_owned(),
                        token: None,
                    },
                )
                .expect_err("untrusted metadata is refused before discovery");
                assert_eq!(error.class_name(), "OAuthInsecureEndpointError", "{untrusted}");
            }
        }
        runtime.gate.end(&operation);
        assert_eq!(requests.load(Ordering::SeqCst), 0, "nothing was fetched for a refused URL");
    }
}

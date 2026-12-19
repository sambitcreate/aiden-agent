//! port-of: main/shared/redaction.test.ts

use aiden_shared::bots::redaction::{redact_credential_tokens, redact_url_credentials};

const MARK: &str = "[x]";

/// ts: redactCredentialTokens removes every known credential shape
#[test]
fn redact_credential_tokens_removes_every_known_credential_shape() {
    let secrets = [
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----",
        "Authorization: Bearer abc.def-123",
        "authorization: bearer: abc123",
        "api_key=s3cr3t",
        "access-token: \"quoted-value\"",
        "\"password\":\"hunter2\"",
        "secret = topsecret",
        "sk-proj-AAAAAAAAAAAAAAAAAAAA",
        "r8_ReplicateCredentialValue123456789",
        "gsk_GroqCredentialValue123456789",
        "pplx-PerplexityCredentialValue123456789",
        "ghp_AAAAAAAAAAAAAAAAAAAA",
        "github_pat_11AAAAAAAAAAAAAAAAAAAA",
        "xoxb-1234567890-abcdef",
        "AKIAABCDEFGHIJKLMNOP",
        "AIzaSyA-1234567890abcdefghij",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36",
    ];
    let fragments = [
        "b3BlbnNzaC1rZXktdjEAAAAA",
        "abc.def-123",
        "abc123",
        "s3cr3t",
        "quoted-value",
        "hunter2",
        "topsecret",
        "AAAAAAAAAAAAAAAAAAAA",
        "abcdef",
        "ABCDEFGHIJKLMNOP",
        "1234567890abcdefghij",
        "SflKxwRJSMeKKF2QT4fwpMeJf36",
    ];
    for secret in secrets {
        let output = redact_credential_tokens(&format!("before {secret} after"), MARK);
        assert!(output.contains(MARK), "not redacted: {secret}");
        for fragment in fragments.iter().filter(|f| secret.contains(**f)) {
            assert!(!output.contains(fragment), "{fragment} leaked from {secret}");
        }
        assert!(output.starts_with("before ") && output.ends_with(" after"), "{output}");
    }
}

/// ts: redactCredentialTokens leaves ordinary prose and short look-alikes alone
#[test]
fn redact_credential_tokens_leaves_ordinary_prose_and_short_look_alikes_alone() {
    for text in [
        "The password field is required.",
        "Use sk-short or ghp_tiny in docs.",
        "AKIA is the access-key prefix.",
        "Token budget exceeded; retry with a smaller prompt.",
    ] {
        assert_eq!(redact_credential_tokens(text, MARK), text);
    }
}

/// ts: redactUrlCredentials masks userinfo and secret query values only
#[test]
fn redact_url_credentials_masks_userinfo_and_secret_query_values_only() {
    assert_eq!(
        redact_url_credentials("fatal: https://user:pa55@github.com/o/r.git?token=abc&ref=main&private_token=xyz"),
        "fatal: https://***@github.com/o/r.git?token=***&ref=main&private_token=***"
    );
    assert_eq!(
        redact_url_credentials("ssh://git@host/repo and https://host/a?Signature=s1&KEY=k2&page=2"),
        "ssh://***@host/repo and https://host/a?Signature=***&KEY=***&page=2"
    );
    assert_eq!(redact_url_credentials("https://host/path?monkey=1"), "https://host/path?monkey=1");
}

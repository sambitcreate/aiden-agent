//! port-of: main/shared/redaction.test.ts

use aiden_shared::redaction::{
    clear_secret_group, redact_credential_tokens, redact_model_text, redact_url_credentials, register_secret_values,
    replace_secret_group,
};
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};

const MARK: &str = "[x]";

/// ts: redactCredentialTokens removes every known credential shape
#[test]
fn redact_credential_tokens_removes_every_known_credential_shape() {
    let secrets = [
        "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAA\n-----END OPENSSH PRIVATE KEY-----",
        "Authorization: Bearer abc.def-123",
        "authorization: bearer: abc123",
        "Basic YWxpY2U6cGFzc3dvcmQ=",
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
        "ya29.a0AbCdEf",
        "1//0gAbCdEfGhIjKlMnOpQrStUv",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36",
    ];
    let fragments = [
        "b3BlbnNzaC1rZXktdjEAAAAA",
        "abc.def-123",
        "abc123",
        "YWxpY2U6cGFzc3dvcmQ=",
        "s3cr3t",
        "quoted-value",
        "hunter2",
        "topsecret",
        "AAAAAAAAAAAAAAAAAAAA",
        "abcdef",
        "ABCDEFGHIJKLMNOP",
        "1234567890abcdefghij",
        "a0AbCdEf",
        "0gAbCdEfGhIjKlMnOpQrStUv",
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
        "Your api key: ****d974 is invalid.",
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

// The rest port tests that main added in #1149, after this branch's TypeScript.

// rust-only: main's "runtime secret registry redacts raw, JSON-escaped, and URI-encoded opaque secrets and replaces stale groups"
#[test]
fn the_registry_redacts_every_encoded_form_and_replaces_stale_groups() {
    let group = "test:redaction-registry-lifecycle";
    let first = "opaque/secret\"value+123&ok";
    let second = "rotated-opaque-credential-999";
    replace_secret_group(group, [first]);
    let json = first.replace('"', "\\\"");
    let uri = "opaque%2Fsecret%22value%2B123%26ok";
    let lower = uri.to_lowercase();
    let redacted = redact_credential_tokens(&format!("raw={first} json=\"{json}\" uri={uri} lower={lower}"), MARK);
    assert_eq!(redacted, "raw=[x] json=\"[x]\" uri=[x] lower=[x]");

    // Rotation drops the stale secret and indexes the new one.
    replace_secret_group(group, [second]);
    assert_eq!(redact_credential_tokens(&format!("old {first} new {second}"), MARK), format!("old {first} new {MARK}"));

    clear_secret_group(group);
    assert_eq!(redact_credential_tokens(&format!("after clear {second}"), MARK), format!("after clear {second}"));
}

// rust-only: a longer secret is removed whole, in either percent case, before a shorter one inside it.
#[test]
fn a_shorter_secret_never_breaks_up_the_encoded_form_of_a_longer_one() {
    let group = "test:redaction-overlapping-encoded-forms";
    replace_secret_group(group, ["alpha_prefix_71", "alpha_prefix_71/beta_tail"]);
    for text in ["alpha_prefix_71%2Fbeta_tail", "alpha_prefix_71%2fbeta_tail", "alpha_prefix_71/beta_tail"] {
        assert_eq!(redact_credential_tokens(&format!("got {text}."), MARK), format!("got {MARK}."), "{text}");
    }
    clear_secret_group(group);
}

// rust-only: main's "runtime secret registry ignores short values and common config literals"
#[test]
fn the_registry_ignores_short_values_and_common_config_literals() {
    let group = "test:redaction-ignored-literals";
    register_secret_values(
        group,
        ["abc", "12", "", "   ", "true", "FALSE", "null", "None", "undefined", "--------", "Production"],
    );
    let prose = "flag=true mode=false empty=null opt=none short=abc -------- Production";
    assert_eq!(redact_model_text(prose), prose);
    clear_secret_group(group);
}

// rust-only: main's "runtime secret registry covers base64/base64url forms and rejects common words"
#[test]
fn the_registry_covers_base64_forms_and_rejects_common_words() {
    let group = "test:redaction-forms";
    let secret = "tok/a+b \"quoted\"-7788";
    replace_secret_group(group, [secret, "production", "automatically", "short"]);
    let sample = format!(
        "b64={} url={} prose=production automatically short",
        STANDARD.encode(secret),
        URL_SAFE_NO_PAD.encode(secret)
    );
    assert_eq!(redact_model_text(&sample), "b64=[REDACTED] url=[REDACTED] prose=production automatically short");
    clear_secret_group(group);
}

// rust-only: main's "unquoted keyed values keep ampersands unless a new query parameter starts"
#[test]
fn unquoted_keyed_values_keep_ampersands_unless_a_new_query_parameter_starts() {
    assert_eq!(redact_credential_tokens("password=p@ss&word", MARK), "password=[x]");
    assert_eq!(
        redact_credential_tokens("https://host/path?token=abc12345&page=2", MARK),
        "https://host/path?token=[x]&page=2"
    );
}

// rust-only: main's "unterminated PEM blocks are redacted through the last line"
#[test]
fn unterminated_pem_blocks_are_redacted_through_the_last_line() {
    let output = redact_credential_tokens("error:\n-----BEGIN PRIVATE KEY-----\nMIIEprivatekeybody\n", MARK);
    assert_eq!(output, "error:\n[x]");
}

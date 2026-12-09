//! The `pairing-requests-v1` fixture (contract revision 20): unauthenticated create, reveal and
//! poll shapes, the sealed grant envelope and the match-code vectors. Ported from
//! `parsePairingRequestsFixture` in `main/services/aiden-remote-protocol.ts`.

use aiden_json::{Object, Value};

use crate::contract::parse_error_envelope;
use crate::error::{ProtoError, fail};
use crate::text::bounded_js_text;
use crate::time::parse_rfc3339;

/// `AIDEN_REMOTE_PAIRING_REQUESTS_FEATURE`.
pub const PAIRING_REQUESTS_FEATURE: &str = "pairing-requests-v1";
/// `PAIRING_REQUEST_FIXTURE_STATES`.
pub const PAIRING_REQUEST_FIXTURE_STATES: [&str; 5] = ["pending", "approved", "denied", "expired", "cancelled"];
/// `PAIRING_REQUEST_ENVELOPE_KIND`.
pub const PAIRING_REQUEST_ENVELOPE_KIND: &str = "aiden-pairing-request-v1";

fn exact_keys(record: &Object, required: &[&str], optional: &[&str], label: &str) -> Result<(), ProtoError> {
    if let Some(key) = record.keys().find(|key| !required.contains(&key.as_str()) && !optional.contains(&key.as_str()))
    {
        return fail(format!("{label} contains unsupported field {key}."));
    }
    for key in required {
        if !record.contains_key(key) {
            return fail(format!("{label} is missing {key}."));
        }
    }
    Ok(())
}

fn fixture_record<'a>(
    value: Option<&'a Value>,
    label: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a Object, ProtoError> {
    let Some(record) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(record, required, optional, label)?;
    Ok(record)
}

/// `fixtureBase64Url`: unpadded base64url carrying exactly `bytes` bytes.
fn fixture_base64url(value: Option<&Value>, label: &str, bytes: usize) -> Result<String, ProtoError> {
    let expected = (bytes * 4).div_ceil(3);
    match value.and_then(Value::as_str) {
        Some(text)
            if text.len() == expected && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Ok(text.to_owned())
        }
        _ => fail(format!("{label} must be {bytes} bytes of unpadded base64url.")),
    }
}

fn fixture_request_id(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(id)
            if id.strip_prefix("pairreq_").is_some_and(|rest| {
                rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            }) =>
        {
            Ok(id.to_owned())
        }
        _ => fail(format!("{label} requestId is invalid.")),
    }
}

fn fixture_timestamp(value: Option<&Value>, label: &str) -> Result<String, ProtoError> {
    match value.and_then(Value::as_str) {
        Some(text) if text.ends_with('Z') && parse_rfc3339(text, label).is_ok() => Ok(text.to_owned()),
        _ => fail(format!("{label} expiresAt must be an RFC 3339 UTC timestamp.")),
    }
}

/// The validated `pairing-requests-v1` fixture; the original value is kept so a test reads it as
/// the shared fixture spells it.
#[derive(Debug, Clone, PartialEq)]
pub struct PairingRequestsFixture {
    /// The validated section.
    pub value: Value,
    /// The one request every status entry names.
    pub request_id: String,
    /// Its expiry.
    pub expires_at: String,
}

/// `parsePairingRequestsFixture`.
pub fn parse_pairing_requests_fixture(value: &Value) -> Result<PairingRequestsFixture, ProtoError> {
    let section = fixture_record(
        Some(value),
        "Pairing requests fixture",
        &["feature", "create", "reveal", "status", "error", "matchCodeVectors"],
        &[],
    )?;
    if section.get("feature").and_then(Value::as_str) != Some(PAIRING_REQUESTS_FEATURE) {
        return fail("Pairing requests fixture names another feature.");
    }
    let create = fixture_record(section.get("create"), "Pairing request create", &["request", "response"], &[])?;
    let create_request = fixture_record(
        create.get("request"),
        "Pairing request create body",
        &["deviceName", "deviceType", "publicKey"],
        &["clientVersion"],
    )?;
    bounded_js_text(create_request.get("deviceName"), "Pairing request deviceName", 80, false)?;
    if !matches!(create_request.get("deviceType").and_then(Value::as_str), Some("mac" | "linux")) {
        return fail("Pairing requests come only from mac or linux devices.");
    }
    fixture_base64url(create_request.get("publicKey"), "Pairing request publicKey", 32)?;
    if let Some(_version) = create_request.get("clientVersion") {
        bounded_js_text(create_request.get("clientVersion"), "Pairing request clientVersion", 40, false)?;
    }
    let created = fixture_record(
        create.get("response"),
        "Pairing request create response",
        &["requestId", "pollSecret", "expiresAt", "hostCommitment"],
        &[],
    )?;
    let request_id = fixture_request_id(created.get("requestId"), "Pairing request create response")?;
    fixture_base64url(created.get("pollSecret"), "Pairing request pollSecret", 32)?;
    let expires_at = fixture_timestamp(created.get("expiresAt"), "Pairing request create response")?;
    fixture_base64url(created.get("hostCommitment"), "Pairing request hostCommitment", 32)?;

    let reveal = fixture_record(section.get("reveal"), "Pairing request reveal", &["request", "response"], &[])?;
    fixture_base64url(
        fixture_record(reveal.get("request"), "Pairing request reveal body", &["requesterNonce"], &[])?
            .get("requesterNonce"),
        "Pairing request requesterNonce",
        32,
    )?;
    fixture_base64url(
        fixture_record(reveal.get("response"), "Pairing request reveal response", &["hostNonce"], &[])?
            .get("hostNonce"),
        "Pairing request hostNonce",
        32,
    )?;

    let Some(statuses) = section.get("status").and_then(Value::as_array).filter(|entries| !entries.is_empty()) else {
        return fail("Pairing request status fixtures must be a non-empty array.");
    };
    for (index, entry) in statuses.iter().enumerate() {
        let label = format!("Pairing request status {index}");
        let status = fixture_record(Some(entry), &label, &["requestId", "state", "expiresAt"], &["envelope"])?;
        if fixture_request_id(status.get("requestId"), &label)? != request_id {
            return fail(format!("{label} names another request."));
        }
        if fixture_timestamp(status.get("expiresAt"), &label)? != expires_at {
            return fail(format!("{label} changes the expiry."));
        }
        let Some(state) =
            status.get("state").and_then(Value::as_str).filter(|state| PAIRING_REQUEST_FIXTURE_STATES.contains(state))
        else {
            return fail(format!("{label} state is invalid."));
        };
        let has_envelope = status.contains_key("envelope");
        if (state == "approved") != has_envelope {
            return fail("Only an approved pairing request carries an envelope, and it always does.");
        }
        if !has_envelope {
            continue;
        }
        let envelope = fixture_record(
            status.get("envelope"),
            &format!("{label} envelope"),
            &[
                "kind",
                "protocolVersion",
                "requestId",
                "expiresAt",
                "hostPublicKey",
                "salt",
                "nonce",
                "ciphertext",
                "tag",
            ],
            &[],
        )?;
        if envelope.get("kind").and_then(Value::as_str) != Some(PAIRING_REQUEST_ENVELOPE_KIND)
            || envelope.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)
        {
            return fail(format!("{label} envelope kind is invalid."));
        }
        if envelope.get("requestId").and_then(Value::as_str) != Some(request_id.as_str())
            || envelope.get("expiresAt").and_then(Value::as_str) != Some(expires_at.as_str())
        {
            return fail(format!("{label} envelope must be bound to its request and expiry."));
        }
        fixture_base64url(envelope.get("hostPublicKey"), &format!("{label} envelope hostPublicKey"), 32)?;
        fixture_base64url(envelope.get("salt"), &format!("{label} envelope salt"), 16)?;
        fixture_base64url(envelope.get("nonce"), &format!("{label} envelope nonce"), 12)?;
        fixture_base64url(envelope.get("tag"), &format!("{label} envelope tag"), 16)?;
        let ciphertext_ok = envelope.get("ciphertext").and_then(Value::as_str).is_some_and(|text| {
            !text.is_empty()
                && text.len() <= 10_923
                && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        });
        if !ciphertext_ok {
            return fail(format!("{label} envelope ciphertext must be bounded unpadded base64url."));
        }
    }

    parse_error_envelope(section.get("error"), "Pairing request error")?;

    let Some(vectors) = section.get("matchCodeVectors").and_then(Value::as_array).filter(|entries| !entries.is_empty())
    else {
        return fail("Pairing request match-code vectors must be a non-empty array.");
    };
    for (index, entry) in vectors.iter().enumerate() {
        let label = format!("Pairing request match-code vector {index}");
        let vector = fixture_record(
            Some(entry),
            &label,
            &[
                "requesterPublicKey",
                "serverSpkiSha256",
                "requestId",
                "requesterNonce",
                "hostNonce",
                "hostCommitment",
                "matchCode",
            ],
            &[],
        )?;
        fixture_base64url(vector.get("requesterPublicKey"), &format!("{label} requesterPublicKey"), 32)?;
        let spki_ok = vector.get("serverSpkiSha256").and_then(Value::as_str).is_some_and(|spki| {
            spki.strip_prefix("sha256/").is_some_and(|rest| {
                rest.ends_with('=') && {
                    let body = &rest[..rest.len() - 1];
                    body.len() == 43 && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
                }
            })
        });
        if !spki_ok {
            return fail(format!("{label} serverSpkiSha256 is invalid."));
        }
        fixture_request_id(vector.get("requestId"), &label)?;
        fixture_base64url(vector.get("requesterNonce"), &format!("{label} requesterNonce"), 32)?;
        fixture_base64url(vector.get("hostNonce"), &format!("{label} hostNonce"), 32)?;
        fixture_base64url(vector.get("hostCommitment"), &format!("{label} hostCommitment"), 32)?;
        let match_code_ok = vector
            .get("matchCode")
            .and_then(Value::as_str)
            .is_some_and(|code| code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
        if !match_code_ok {
            return fail(format!("{label} matchCode must be six digits."));
        }
    }
    Ok(PairingRequestsFixture { value: value.clone(), request_id, expires_at })
}

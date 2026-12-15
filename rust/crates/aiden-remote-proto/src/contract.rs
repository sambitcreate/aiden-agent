//! The v0.1 sections of `parseAidenRemoteContractFixture`: the fail-closed checks the TS parser
//! runs over `protocol/aiden-remote/v1/fixtures/contract.json` for health, pairing bootstrap and
//! exchange, the server projection, the chat, chat summaries, the turn stream and the error
//! envelope, with the TS messages. Later sections (Bots, progress, host feed, voice, …) port with
//! their milestones; [`parse_contract_core`] ignores them.
//!
//! The same validators guard the live host: [`parse_pairing_bootstrap`], [`parse_error_envelope`]
//! and [`parse_capability_list`] are what the Rust server runs before it emits these shapes.

use aiden_json::{Object, Value};

use crate::dto::{
    self, ChatProjection, ChatSummaryPage, ErrorEnvelope, Health, PairingBootstrap, PairingExchangeResponse, ServerInfo,
};
use crate::endpoint::assert_endpoint;
use crate::error::{ProtoError, fail};
use crate::limits::{
    CHAT_SUMMARY_MAX_CURSOR_LENGTH, CHAT_SUMMARY_MAX_LIMIT, CHAT_VISUALS_CONTRACT_REVISION, MAX_IDENTIFIER_LENGTH,
    MAX_SERVER_FEATURE_LENGTH, MAX_SERVER_FEATURES, PROTOCOL_VERSION,
};
use crate::sse::{StreamEvent, assert_ordered_events, parse_stream_event, safe_integer};
use crate::strict_json::assert_json_value;
use crate::text::{bounded_js_text, scalar_len};
use crate::time::{date_time_value, parse_rfc3339};
use crate::tokens::{Capability, ErrorCode, EventType, LEGACY_CAPABILITIES};

/// Features the canonical fixture's server must advertise (revision ≥ 34 adds gzip speech).
const REQUIRED_FIXTURE_FEATURES: &[(&str, &str)] = &[
    ("chat-summaries-v1", "Fixture server must advertise chat summaries."),
    ("chat-run-input-v1", "Fixture server must advertise chat run input."),
    ("chat-question-prompts-v1", "Fixture server must advertise chat question prompts."),
    ("chat-skills-v1", "Fixture server must advertise chat skills."),
    ("chat-agent-interrupt-v1", "Fixture server must advertise chat agent interrupt."),
    ("chat-read-state-v1", "Fixture server must advertise chat read state."),
];

/// The v0.1 sections of the contract fixture, decoded.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractCore {
    /// `contractRevision`.
    pub contract_revision: i64,
    /// `capabilities`.
    pub capabilities: Vec<Capability>,
    /// `health`.
    pub health: Health,
    /// `pairingBootstrap`.
    pub pairing_bootstrap: PairingBootstrap,
    /// `server`.
    pub server: ServerInfo,
    /// `pairingExchange`.
    pub pairing_exchange: PairingExchangeResponse,
    /// `chat`.
    pub chat: ChatProjection,
    /// `chatSummaries`.
    pub chat_summaries: ChatSummaryPage,
    /// `events` (unknown nonterminal events dropped).
    pub events: Vec<StreamEvent>,
    /// `error`.
    pub error: ErrorEnvelope,
}

fn exact_keys(record: &Object, allowed: &[&str], label: &str) -> Result<(), ProtoError> {
    match record.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => fail(format!("{label} contains unsupported field {key}.")),
        None => Ok(()),
    }
}

fn required_string<'a>(record: &'a Object, key: &str) -> Result<&'a str, ProtoError> {
    match record.get(key) {
        Some(Value::String(text)) if !text.is_empty() => Ok(text.as_str()),
        _ => fail(format!("Aiden Remote fixture field {key} must be a non-empty string.")),
    }
}

fn bounded_string<'a>(record: &'a Object, key: &str, maximum: usize) -> Result<&'a str, ProtoError> {
    let value = required_string(record, key)?;
    if scalar_len(value) > maximum {
        return fail(format!("Aiden Remote field {key} exceeds {maximum} characters."));
    }
    Ok(value)
}

fn is_base64url_32(value: &str) -> bool {
    value.len() == 43 && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn assert_base64url_32(value: &str, label: &str) -> Result<(), ProtoError> {
    if !is_base64url_32(value) {
        return fail(format!("{label} must encode exactly 32 random bytes as unpadded base64url."));
    }
    Ok(())
}

/// `^sha256/[A-Za-z0-9+/]{43}=$`.
pub fn is_spki_pin(value: &str) -> bool {
    value.strip_prefix("sha256/").and_then(|rest| rest.strip_suffix('=')).is_some_and(|body| {
        body.len() == 43 && body.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/')
    })
}

/// `parseCapabilityList`: known, unique, and `bot:write` only with `bot:read`.
pub fn parse_capability_list(value: Option<&Value>, label: &str) -> Result<Vec<Capability>, ProtoError> {
    let Some(entries) = value.and_then(Value::as_array).filter(|entries| entries.len() <= Capability::ALL.len()) else {
        return fail(format!("{label} capabilities must be an array."));
    };
    let mut capabilities = Vec::with_capacity(entries.len());
    for entry in entries {
        let capability = entry.as_str().and_then(Capability::parse).ok_or_else(|| {
            let shown = entry.as_str().map_or_else(|| aiden_json::to_string(entry), str::to_owned);
            ProtoError::new(format!("Unknown {label} capability {shown}."))
        })?;
        if capabilities.contains(&capability) {
            return fail(format!("{label} capabilities must be unique."));
        }
        capabilities.push(capability);
    }
    if capabilities.contains(&Capability::BotWrite) && !capabilities.contains(&Capability::BotRead) {
        return fail(format!("{label} bot:write capability requires bot:read."));
    }
    Ok(capabilities)
}

/// The pairing-bootstrap checks: exact keys, version, bounded instance, canonical endpoint, SPKI
/// pin, 32-byte secret and strict expiry. Returns the bootstrap and its expiry (epoch ms).
pub fn parse_pairing_bootstrap(value: Option<&Value>) -> Result<(PairingBootstrap, i64), ProtoError> {
    let Some(bootstrap) = value.and_then(Value::as_object) else {
        return fail("Fixture pairing bootstrap is invalid.");
    };
    exact_keys(
        bootstrap,
        &["protocolVersion", "instanceId", "endpoint", "serverSpkiSha256", "secret", "expiresAt"],
        "Fixture pairing bootstrap",
    )?;
    if bootstrap.get("protocolVersion").and_then(Value::as_f64) != Some(f64::from(PROTOCOL_VERSION)) {
        return fail("Fixture pairing bootstrap protocolVersion must be 1.");
    }
    bounded_string(bootstrap, "instanceId", MAX_IDENTIFIER_LENGTH)?;
    let endpoint = required_string(bootstrap, "endpoint")?;
    let fingerprint = required_string(bootstrap, "serverSpkiSha256")?;
    let secret = required_string(bootstrap, "secret")?;
    assert_endpoint(endpoint)?;
    if !is_spki_pin(fingerprint) {
        return fail("Pairing bootstrap fingerprint must be a SHA-256 SPKI digest.");
    }
    assert_base64url_32(secret, "Pairing bootstrap secret")?;
    let expiry = parse_rfc3339(required_string(bootstrap, "expiresAt")?, "Pairing bootstrap expiry")?;
    let decoded = dto::from_value(value.unwrap_or(&Value::Null))?;
    Ok((decoded, expiry))
}

fn parse_server(value: Option<&Value>, contract_revision: i64, instance_id: &str) -> Result<ServerInfo, ProtoError> {
    let server = match value.and_then(Value::as_object) {
        Some(server) if matches!(server.get("serverTime"), Some(Value::String(_))) => server,
        _ => return fail("Fixture serverTime must be a strict RFC 3339 date-time."),
    };
    exact_keys(
        server,
        &[
            "protocolVersion",
            "instanceId",
            "name",
            "deviceName",
            "appVersion",
            "capabilities",
            "serverCapabilities",
            "connectionMode",
            "minimumClientVersion",
            "features",
            "serverTime",
            "host",
        ],
        "Fixture server projection",
    )?;
    if contract_revision >= 71 && !server.contains_key("host") {
        return fail("Fixture server must name its host from contract revision 71.");
    }
    if let Some(host) = server.get("host") {
        let host = host.as_object().ok_or_else(|| ProtoError::new("Server host must be an object."))?;
        exact_keys(host, &["platform", "kind"], "Server host")?;
        if !host
            .get("platform")
            .and_then(Value::as_str)
            .is_some_and(|value| ["darwin", "linux", "other"].contains(&value))
        {
            return fail("Server host platform is invalid.");
        }
        if !host.get("kind").and_then(Value::as_str).is_some_and(|value| ["desktop", "server"].contains(&value)) {
            return fail("Server host kind is invalid.");
        }
    }
    if server.get("protocolVersion").and_then(Value::as_f64) != Some(f64::from(PROTOCOL_VERSION)) {
        return fail("Fixture server protocolVersion must be 1.");
    }
    if bounded_string(server, "instanceId", MAX_IDENTIFIER_LENGTH)? != instance_id {
        return fail("Fixture server instance does not match bootstrap.");
    }
    bounded_string(server, "name", 80)?;
    if server.contains_key("deviceName") {
        bounded_string(server, "deviceName", 80)?;
    }
    bounded_string(server, "appVersion", 40)?;
    if server.contains_key("minimumClientVersion") {
        bounded_string(server, "minimumClientVersion", 40)?;
    }
    let device = parse_capability_list(server.get("capabilities"), "server device-grant")?;
    let supported = parse_capability_list(server.get("serverCapabilities"), "server-supported")?;
    let Some(features) = server.get("features").and_then(Value::as_array).filter(|f| f.len() <= MAX_SERVER_FEATURES)
    else {
        return fail("Fixture server features must be a bounded array.");
    };
    let mut seen: Vec<&str> = Vec::new();
    for feature in features {
        let token = feature.as_str().filter(|token| is_feature_token(token));
        let Some(token) = token else { return fail("Fixture server feature is invalid.") };
        if seen.contains(&token) {
            return fail("Fixture server features must be unique.");
        }
        seen.push(token);
    }
    for (feature, message) in REQUIRED_FIXTURE_FEATURES {
        if !seen.contains(feature) {
            return fail(*message);
        }
    }
    if contract_revision >= 34 && !seen.contains(&"speech-request-gzip-v1") {
        return fail("Fixture server must advertise gzip speech requests.");
    }
    for feature in ["chat-tasks-v1", "chat-agents-v1"] {
        if !seen.contains(&feature) {
            return fail(format!("Fixture server must advertise {feature}."));
        }
    }
    if !device.iter().all(|capability| supported.contains(capability)) {
        return fail("Fixture device capabilities must be a subset of server-supported capabilities.");
    }
    if !server
        .get("connectionMode")
        .and_then(Value::as_str)
        .is_some_and(|mode| ["lan", "tailscale", "both"].contains(&mode))
    {
        return fail("Fixture server connectionMode is invalid.");
    }
    parse_rfc3339(required_string(server, "serverTime")?, "Fixture serverTime")?;
    dto::from_value(value.unwrap_or(&Value::Null))
}

/// `^[a-z0-9][a-z0-9-]{0,63}$` (and at most 64 characters).
pub fn is_feature_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= MAX_SERVER_FEATURE_LENGTH
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes.iter().all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

/// `parseAidenRemoteSkillCatalogEntry`.
fn parse_skill_catalog_entry(value: &Value, label: &str) -> Result<(), ProtoError> {
    let Some(entry) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(entry, &["invocationId", "name", "description", "source", "available", "unavailableReason"], label)?;
    bounded_string(entry, "invocationId", 64)?;
    bounded_string(entry, "name", 80)?;
    // A skill with no description frontmatter legitimately projects "".
    match entry.get("description").and_then(Value::as_str) {
        Some(description) if scalar_len(description) <= 240 => {}
        Some(_) => return fail("Aiden Remote field description exceeds 240 characters."),
        None => return fail("Aiden Remote fixture field description must be a string."),
    }
    if !entry
        .get("source")
        .and_then(Value::as_str)
        .is_some_and(|source| ["builtin", "configured", "workspace", "global"].contains(&source))
    {
        return fail(format!("{label} source is invalid."));
    }
    let Some(available) = entry.get("available").and_then(Value::as_bool) else {
        return fail(format!("{label} available must be a boolean."));
    };
    let reason = entry.contains_key("unavailableReason");
    if reason {
        bounded_string(entry, "unavailableReason", 160)?;
    }
    match (available, reason) {
        (true, true) => fail(format!("{label} unavailableReason is only valid when unavailable.")),
        (false, false) => fail(format!("{label} unavailableReason is required when unavailable.")),
        _ => Ok(()),
    }
}

/// `parseAidenRemoteSkillCatalog`. The keys are exact, so the checked value is the parsed one.
pub fn parse_skill_catalog(value: &Value, label: &str) -> Result<Value, ProtoError> {
    let Some(catalog) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    exact_keys(catalog, &["skills"], label)?;
    let Some(skills) = catalog.get("skills").and_then(Value::as_array).filter(|skills| skills.len() <= 500) else {
        return fail(format!("{label} skills must be a bounded array."));
    };
    let mut ids = std::collections::HashSet::new();
    for skill in skills {
        parse_skill_catalog_entry(skill, label)?;
        if !ids.insert(skill.get("invocationId").and_then(Value::as_str)) {
            return fail(format!("{label} invocationIds must be unique."));
        }
    }
    Ok(value.clone())
}

/// `parseLegacyNonNegotiatingFixture`: what a device paired before capability negotiation sees.
/// The keys are exact, so the checked value is the parsed one.
pub fn parse_legacy_non_negotiating(value: &Value, instance_id: &str) -> Result<Value, ProtoError> {
    let (Some(section), Some(pairing), Some(server)) = (
        value.as_object(),
        value.get("pairingExchange").and_then(Value::as_object),
        value.get("server").and_then(Value::as_object),
    ) else {
        return fail("Legacy non-negotiating fixture is invalid.");
    };
    exact_keys(section, &["pairingExchange", "server"], "Legacy non-negotiating fixture")?;
    exact_keys(
        pairing,
        &[
            "protocolVersion",
            "instanceId",
            "deviceId",
            "credential",
            "capabilities",
            "displayName",
            "endpoint",
            "serverSpkiSha256",
        ],
        "Legacy pairing exchange",
    )?;
    exact_keys(
        server,
        &[
            "protocolVersion",
            "instanceId",
            "name",
            "appVersion",
            "capabilities",
            "connectionMode",
            "minimumClientVersion",
            "serverTime",
        ],
        "Legacy server projection",
    )?;
    if [pairing, server].iter().any(|side| side.get("protocolVersion").and_then(Value::as_f64) != Some(1.0)) {
        return fail("Legacy fixture protocolVersion must be 1.");
    }
    if [pairing, server].iter().any(|side| side.get("instanceId").and_then(Value::as_str) != Some(instance_id)) {
        return fail("Legacy fixture instance does not match the canonical fixture.");
    }
    assert_endpoint(bounded_js_text(pairing.get("endpoint"), "Legacy pairing endpoint", 2_048, false)?)?;
    if !is_spki_pin(bounded_js_text(pairing.get("serverSpkiSha256"), "Legacy pairing fingerprint", 80, false)?) {
        return fail("Legacy pairing fingerprint must be a SHA-256 SPKI digest.");
    }
    let paired = parse_capability_list(pairing.get("capabilities"), "legacy pairing")?;
    let granted = parse_capability_list(server.get("capabilities"), "legacy server device-grant")?;
    if paired != granted || paired.iter().any(|capability| !LEGACY_CAPABILITIES.contains(capability)) {
        return fail("Legacy non-negotiating fixture must contain only matching legacy grants.");
    }
    bounded_js_text(pairing.get("instanceId"), "Legacy pairing instanceId", 128, false)?;
    bounded_js_text(pairing.get("deviceId"), "Legacy pairing deviceId", 128, false)?;
    assert_base64url_32(
        bounded_js_text(pairing.get("credential"), "Legacy pairing credential", 43, false)?,
        "Legacy pairing credential",
    )?;
    if pairing.contains_key("displayName") {
        bounded_js_text(pairing.get("displayName"), "Legacy pairing displayName", 80, false)?;
    }
    bounded_js_text(server.get("name"), "Legacy server name", 80, false)?;
    bounded_js_text(server.get("appVersion"), "Legacy server appVersion", 40, false)?;
    if !server
        .get("connectionMode")
        .and_then(Value::as_str)
        .is_some_and(|mode| ["lan", "tailscale", "both"].contains(&mode))
    {
        return fail("Legacy server connectionMode is invalid.");
    }
    if server.contains_key("minimumClientVersion") {
        bounded_js_text(server.get("minimumClientVersion"), "Legacy server minimumClientVersion", 40, false)?;
    }
    date_time_value(bounded_js_text(server.get("serverTime"), "Legacy serverTime", 80, false)?, "Legacy serverTime")?;
    Ok(value.clone())
}

/// `parseErrorEnvelopeFixture`.
pub fn parse_error_envelope(value: Option<&Value>, label: &str) -> Result<ErrorEnvelope, ProtoError> {
    let (Some(envelope), Some(body)) =
        (value.and_then(Value::as_object), value.and_then(|value| value.get("error")).and_then(Value::as_object))
    else {
        return fail(format!("{label} is invalid."));
    };
    exact_keys(envelope, &["error"], label)?;
    exact_keys(body, &["code", "message", "requestId", "retryable", "details"], &format!("{label} error"))?;
    let code = required_string(body, "code")?;
    if ErrorCode::parse(code).is_none() {
        return fail(format!("Unknown Aiden Remote error code {code}."));
    }
    if scalar_len(required_string(body, "message")?) > 2_000 {
        return fail("Error message is too long.");
    }
    if scalar_len(required_string(body, "requestId")?) > 128 {
        return fail("Error requestId is too long.");
    }
    if body.get("retryable").and_then(Value::as_bool).is_none() {
        return fail("Error retryable must be boolean.");
    }
    if let Some(details) = body.get("details") {
        let details = details.as_object().ok_or_else(|| ProtoError::new("Error details must be an object."))?;
        exact_keys(
            details,
            &[
                "currentRevision",
                "retryAfterSeconds",
                "chatId",
                "minimumClientVersion",
                "limit",
                "field",
                "decision",
                "outcome",
                "resolvedAt",
                "reason",
                "canContinueInNewChat",
            ],
            "Error details",
        )?;
        for (key, maximum) in [("currentRevision", 128), ("chatId", 128), ("minimumClientVersion", 40), ("field", 120)]
        {
            if let Some(detail) = details.get(key)
                && !detail.as_str().is_some_and(|text| !text.is_empty() && scalar_len(text) <= maximum)
            {
                return fail(format!("Error detail {key} is invalid."));
            }
        }
        for (key, maximum) in [("retryAfterSeconds", 86_400), ("limit", 1_000_000)] {
            if let Some(detail) = details.get(key)
                && safe_integer(Some(detail)).is_none_or(|number| !(0..=maximum).contains(&number))
            {
                return fail(format!("Error detail {key} is invalid."));
            }
        }
        let member = |key: &str, values: &[&str]| {
            details.get(key).is_none_or(|value| value.as_str().is_some_and(|value| values.contains(&value)))
        };
        if !member("decision", &["allow", "deny", "expired", "cancelled"]) {
            return fail("Error detail decision is invalid.");
        }
        if !member("outcome", &["answered", "expired", "cancelled"]) {
            return fail("Error detail outcome is invalid.");
        }
        if let Some(resolved) = details.get("resolvedAt") {
            let resolved = resolved.as_str().ok_or_else(|| ProtoError::new("Error detail resolvedAt is invalid."))?;
            parse_rfc3339(resolved, "Error detail resolvedAt")?;
        }
        if !member("reason", &["folder_missing", "worktree_missing"]) {
            return fail("Error detail reason is invalid.");
        }
        if details.get("canContinueInNewChat").is_some_and(|value| value.as_bool().is_none()) {
            return fail("Error detail canContinueInNewChat is invalid.");
        }
        if (details.contains_key("reason") || details.contains_key("canContinueInNewChat"))
            && code != "workspace_unavailable"
        {
            return fail("Error details reason and canContinueInNewChat belong to workspace_unavailable.");
        }
    }
    dto::from_value(value.unwrap_or(&Value::Null))
}

/// `parseAidenRemoteChatSummaryProjection` (structure, bounds, private fields, revision and
/// revision-52 signal rules). The unusable Inbox bucket pair is dropped, never fatal.
pub fn parse_chat_summary_projection(value: &Value, label: &str) -> Result<Value, ProtoError> {
    crate::private_fields::assert_no_private_summary_fields(value, label)?;
    let Some(row) = value.as_object() else {
        return fail(format!("{label} must be an object."));
    };
    // Revision 21: a row shows the sidebar's lineage glyph and never the summary.
    if let Some(lineage) = row.get("forkedFrom") {
        crate::fork::parse_fork_lineage_projection(lineage, label, false)?;
    }
    let safe_id = |text: Option<&str>| {
        text.is_some_and(|id| {
            (1..=128).contains(&id.len())
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
        })
    };
    let id = bounded_js_text(row.get("id"), &format!("{label} id"), 128, false)?;
    let workspace_id = bounded_js_text(row.get("workspaceId"), &format!("{label} workspaceId"), 128, false)?;
    if !safe_id(Some(id)) || !safe_id(Some(workspace_id)) {
        return fail(format!("{label} identifiers are invalid."));
    }
    if row.get("titlePending").and_then(Value::as_bool).is_none() {
        return fail(format!("{label} titlePending must be a boolean."));
    }
    let created = date_time_value(
        bounded_js_text(row.get("createdAt"), &format!("{label} createdAt"), 80, false)?,
        &format!("{label} createdAt"),
    )?;
    let updated = date_time_value(
        bounded_js_text(row.get("updatedAt"), &format!("{label} updatedAt"), 80, false)?,
        &format!("{label} updatedAt"),
    )?;
    if crate::time::compare_rfc3339(updated, &format!("{label} updatedAt"), created, &format!("{label} createdAt"))?
        .is_lt()
    {
        return fail(format!("{label} updatedAt must not precede createdAt."));
    }
    let revision = bounded_js_text(row.get("revision"), &format!("{label} revision"), 64, false)?;
    let b64url = |text: &str| text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let revision_ok =
        revision.len() == 47 && revision.strip_prefix("rev_").is_some_and(|rest| rest.len() == 43 && b64url(rest));
    if !revision_ok {
        return fail(format!("{label} revision is invalid."));
    }
    bounded_js_text(row.get("title"), &format!("{label} title"), 1_024, true)?;
    let member = |key: &str, allowed: &[&str]| match row.get(key) {
        None => Ok(()),
        Some(value) => match value.as_str().filter(|text| allowed.contains(text)) {
            Some(_) => Ok(()),
            None => fail(format!("{label} {key} is invalid.")),
        },
    };
    member("activity", &["idle", "active"])?;
    member("rowState", &["needs_approval", "needs_input", "working", "idle"])?;
    if row.get("unread").is_some_and(|value| value.as_bool().is_none()) {
        return fail(format!("{label} unread must be a boolean."));
    }
    if row.get("lastRunFailed").is_some_and(|value| value.as_bool() != Some(true)) {
        return fail(format!("{label} lastRunFailed must be true when present."));
    }
    for field in ["attentionSince", "runStartedAt", "lastAssistantAt", "pinnedAt", "doneAt", "snoozedUntil"] {
        if let Some(value) = row.get(field) {
            let text = bounded_js_text(Some(value), &format!("{label} {field}"), 80, false)?;
            date_time_value(text, &format!("{label} {field}"))?;
        }
    }
    let mut sanitized = value.clone();
    let Some(out) = sanitized.as_object_mut() else { unreachable!("checked") };
    // `lastAssistantMessageId` is dropped unless it is a safe identifier.
    if out.get("lastAssistantMessageId").and_then(Value::as_str).is_none_or(|id| !safe_id(Some(id))) {
        out.remove("lastAssistantMessageId");
    }
    if let Some(revision) = row.get("triageRevision") {
        let revision = safe_integer(Some(revision))
            .filter(|value| (1..=i64::try_from(crate::limits::MAX_SAFE_INTEGER).unwrap_or(i64::MAX)).contains(value));
        if revision.is_none() {
            return fail(format!("{label} triageRevision is invalid."));
        }
    } else if ["pinnedAt", "doneAt", "snoozedUntil"].iter().any(|key| row.contains_key(key)) {
        return fail(format!("{label} triage times need a triageRevision."));
    }
    // The host's bucket travels with its sort time; a pair the desktop cannot use is dropped.
    const BUCKETS: [&str; 7] = ["needs_you", "pinned", "updates", "earlier", "working", "snoozed", "done"];
    let placement_ok = out.get("inboxBucket").and_then(Value::as_str).is_some_and(|bucket| BUCKETS.contains(&bucket))
        && out
            .get("inboxSortAt")
            .and_then(Value::as_str)
            .is_some_and(|sort| parse_rfc3339(sort, "inboxSortAt").is_ok());
    if !placement_ok {
        out.remove("inboxBucket");
        out.remove("inboxSortAt");
    }
    Ok(sanitized)
}

/// `parseAidenRemoteChatSummaryPage` (structure, bounds, unique ids, cursor grammar, and every
/// row's own projection rules).
pub fn parse_chat_summary_page(value: Option<&Value>, label: &str) -> Result<ChatSummaryPage, ProtoError> {
    let Some(page) = value.and_then(Value::as_object) else {
        return fail(format!("{label} must be an object."));
    };
    assert_json_value(value.unwrap_or(&Value::Null), label)?;
    crate::private_fields::assert_no_private_summary_fields(value.unwrap_or(&Value::Null), label)?;
    let Some(summaries) =
        page.get("summaries").and_then(Value::as_array).filter(|rows| rows.len() <= CHAT_SUMMARY_MAX_LIMIT as usize)
    else {
        return fail(format!("{label} summaries are invalid."));
    };
    let mut ids: Vec<String> = Vec::new();
    let mut sanitized_rows = Vec::with_capacity(summaries.len());
    for (index, row) in summaries.iter().enumerate() {
        let row_label = format!("{label} summary {index}");
        let id = bounded_js_text(row.get("id"), &format!("{row_label} id"), 128, false)?;
        if ids.iter().any(|seen| seen == id) {
            return fail(format!("{label} contains duplicate chat ids."));
        }
        ids.push(id.to_owned());
        sanitized_rows.push(parse_chat_summary_projection(row, &row_label)?);
    }
    if let Some(cursor) = page.get("nextCursor") {
        let cursor =
            bounded_js_text(Some(cursor), &format!("{label} nextCursor"), CHAT_SUMMARY_MAX_CURSOR_LENGTH, false)?;
        if !is_summary_cursor(cursor) {
            return fail(format!("{label} nextCursor is invalid."));
        }
    }
    let mut sanitized = value.cloned().unwrap_or(Value::Null);
    if let Some(object) = sanitized.as_object_mut() {
        object.insert("summaries", Value::Array(sanitized_rows));
    }
    dto::from_value(&sanitized)
}

/// `^cur_[A-Za-z0-9_-]{1,384}\.[A-Za-z0-9_-]{43}$`.
pub fn is_summary_cursor(cursor: &str) -> bool {
    let b64 = |part: &str| part.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
    cursor
        .strip_prefix("cur_")
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(body, mac)| (1..=384).contains(&body.len()) && b64(body) && mac.len() == 43 && b64(mac))
}

/// The v0.1 prefix of `parseAidenRemoteContractFixture`.
pub fn parse_contract_core(value: &Value) -> Result<ContractCore, ProtoError> {
    let Some(fixture) = value.as_object() else {
        return fail("Aiden Remote contract fixture must be an object.");
    };
    if fixture.get("protocolVersion").and_then(Value::as_f64) != Some(f64::from(PROTOCOL_VERSION)) {
        return fail("Aiden Remote contract fixture protocolVersion must be 1.");
    }
    let Some(contract_revision) = safe_integer(fixture.get("contractRevision")) else {
        return fail("Aiden Remote fixture field contractRevision must be a safe integer.");
    };
    if contract_revision < 12 {
        return fail("The canonical progress fixture requires contractRevision 12 or newer.");
    }
    if fixture.get("generated") != Some(&Value::Bool(false)) {
        return fail("The canonical fixture must be synthetic.");
    }
    bounded_js_text(fixture.get("notice"), "Fixture notice", 280, false)?;
    let capabilities = parse_capability_list(fixture.get("capabilities"), "fixture")?;
    let health = match fixture.get("health").and_then(Value::as_object) {
        Some(health)
            if health.get("ok") == Some(&Value::Bool(true))
                && health.get("protocolVersion").and_then(Value::as_f64) == Some(1.0) =>
        {
            exact_keys(health, &["ok", "protocolVersion"], "Fixture health response")?;
            dto::from_value(fixture.get("health").unwrap_or(&Value::Null))?
        }
        _ => return fail("Fixture health response is invalid."),
    };
    let (pairing_bootstrap, expiry) = parse_pairing_bootstrap(fixture.get("pairingBootstrap"))?;
    let server = parse_server(fixture.get("server"), contract_revision, &pairing_bootstrap.instance_id)?;
    let server_time = parse_rfc3339(&server.server_time, "Fixture serverTime")?;
    if expiry <= server_time {
        return fail("Pairing bootstrap must not be expired.");
    }
    if expiry - server_time > 5 * 60_000 {
        return fail("Pairing bootstrap TTL must not exceed five minutes.");
    }
    let pairing_exchange = parse_pairing_exchange(fixture.get("pairingExchange"), &pairing_bootstrap, &server)?;
    let chat =
        dto::parse_chat_projection_labelled(fixture.get("chat").unwrap_or(&Value::Null), "Fixture Chat response")?;
    // The canonical Chat is the canonical Bot's chat. Only the Bot id is read here; the full Bot
    // sections port with Bots (v0.5).
    let Some(canonical_bot_id) =
        fixture.get("botSummary").and_then(Value::as_object).and_then(|summary| summary.get("id"))
    else {
        return fail("Canonical Bot fixture identities do not agree.");
    };
    let canonical_bot_id = dto::bounded_bot_id(Some(canonical_bot_id), "Fixture bot summary id")?;
    if chat.bot_id.as_deref() != Some(canonical_bot_id.as_str()) {
        return fail("Canonical Chat response selections or Bot identity do not agree.");
    }
    if chat.messages.iter().any(|message| message.visuals.as_ref().is_some_and(|visuals| !visuals.is_empty()))
        && contract_revision < i64::from(CHAT_VISUALS_CONTRACT_REVISION)
    {
        return fail("Chat visuals fixtures require contract revision 28.");
    }
    let chat_summaries = parse_chat_summary_page(fixture.get("chatSummaries"), "Fixture Chat summary page")?;
    let Some(raw_events) = fixture.get("events").and_then(Value::as_array) else {
        return fail("Fixture events must be an array.");
    };
    let mut events = Vec::new();
    for raw in raw_events {
        if let Some(event) = parse_stream_event(raw)? {
            events.push(event);
        }
    }
    assert_ordered_events(&events)?;
    if events.iter().any(|event| {
        matches!(event.event_type, EventType::TaskUpdate | EventType::AgentsUpdate | EventType::AppControlsChanged)
    }) {
        return fail("Ordinary turn streams must not carry chat progress projections.");
    }
    let error = parse_error_envelope(fixture.get("error"), "Fixture error envelope")?;
    Ok(ContractCore {
        contract_revision,
        capabilities,
        health,
        pairing_bootstrap,
        server,
        pairing_exchange,
        chat,
        chat_summaries,
        events,
        error,
    })
}

fn parse_pairing_exchange(
    value: Option<&Value>,
    bootstrap: &PairingBootstrap,
    server: &ServerInfo,
) -> Result<PairingExchangeResponse, ProtoError> {
    let Some(exchange) = value.and_then(Value::as_object) else {
        return fail("Fixture pairing exchange is invalid.");
    };
    exact_keys(
        exchange,
        &[
            "protocolVersion",
            "instanceId",
            "deviceId",
            "credential",
            "capabilities",
            "displayName",
            "endpoint",
            "serverSpkiSha256",
        ],
        "Fixture pairing exchange",
    )?;
    if exchange.get("protocolVersion").and_then(Value::as_f64) != Some(1.0) {
        return fail("Pairing exchange protocolVersion must be 1.");
    }
    if bounded_string(exchange, "instanceId", MAX_IDENTIFIER_LENGTH)? != bootstrap.instance_id {
        return fail("Pairing exchange instance does not match bootstrap.");
    }
    bounded_string(exchange, "deviceId", MAX_IDENTIFIER_LENGTH)?;
    assert_base64url_32(required_string(exchange, "credential")?, "Pairing device credential")?;
    let capabilities = parse_capability_list(exchange.get("capabilities"), "pairing")?;
    if capabilities != server.capabilities {
        return fail("Pairing exchange and server device capabilities must match.");
    }
    bounded_string(exchange, "displayName", 80)?;
    if required_string(exchange, "endpoint")? != bootstrap.endpoint
        || required_string(exchange, "serverSpkiSha256")? != bootstrap.server_spki_sha256
    {
        return fail("Pairing exchange identity does not match bootstrap.");
    }
    dto::from_value(value.unwrap_or(&Value::Null))
}

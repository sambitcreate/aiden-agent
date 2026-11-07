//! Aiden Remote v1 transport. Blocking methods belong on a worker thread.
//! A send is attempted once. Callers retain its idempotency key after uncertain outcomes.
use aes_gcm::{
    Aes256Gcm, KeyInit,
    aead::{Aead, Payload},
};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, Utc};
use reqwest::{
    Method,
    blocking::{Client as Http, Response},
};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fmt,
    io::{BufRead, BufReader, Read},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

pub type Result<T> = std::result::Result<T, RemoteError>;
#[derive(Clone, Debug)]
pub struct RemoteError {
    pub status: Option<u16>,
    pub code: String,
    pub message: String,
}
impl fmt::Display for RemoteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for RemoteError {}
fn invalid(message: &str) -> RemoteError {
    RemoteError {
        status: None,
        code: "invalid_response".into(),
        message: message.into(),
    }
}
fn network(_: impl fmt::Display) -> RemoteError {
    invalid(
        "The secure connection failed. Check the host address and trusted pairing, then reconnect.",
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Trust {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ca_certificate_der_base64: Option<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub endpoint: String,
    pub instance_id: String,
    pub device_id: String,
    pub display_name: String,
    pub server_spki_sha256: String,
    pub trust: Trust,
    pub capabilities: Vec<String>,
}
pub enum PairInput {
    Payload(String),
    Manual { endpoint: String, code: String },
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Bootstrap {
    protocol_version: u32,
    instance_id: String,
    endpoint: String,
    server_spki_sha256: String,
    secret: String,
    expires_at: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PairPayload {
    kind: String,
    bootstrap: Bootstrap,
    trust: Trust,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Exchange {
    protocol_version: u32,
    instance_id: String,
    device_id: String,
    credential: String,
    capabilities: Vec<String>,
    endpoint: String,
    server_spki_sha256: String,
    display_name: Option<String>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub permission: String,
    #[serde(default)]
    pub no_workspace: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chat {
    pub id: String,
    pub workspace_id: String,
    pub title: String,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    #[serde(default)]
    pub messages: Vec<Message>,
    pub revision: String,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Message {
    pub id: String,
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub timeline: Option<Value>,
}
#[path = "remote_question_recaps.rs"]
mod question_recaps;
pub use question_recaps::{
    RecapAnswerKind, RecapOutcome, SettledQuestionRecap, settled_question_recaps,
};
#[derive(Clone, Debug, Deserialize)]
pub struct Provider {
    pub id: String,
    pub label: String,
    pub models: Vec<Model>,
}
#[derive(Clone, Debug, Deserialize)]
pub struct Model {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub hidden: bool,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub instance_id: String,
    pub protocol_version: u32,
    #[serde(default)]
    pub features: Vec<String>,
    pub capabilities: Vec<String>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnReceipt {
    pub turn_id: String,
    pub stream_id: String,
    pub status: String,
    pub message: Message,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamEvent {
    pub protocol_version: u32,
    pub stream_id: String,
    pub sequence: u64,
    #[serde(rename = "type")]
    pub type_: String,
    pub terminal: bool,
    #[serde(default)]
    pub payload: Value,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunEvent {
    pub protocol_version: u32,
    #[serde(rename = "streamId")]
    pub run_id: String,
    pub sequence: u64,
    #[serde(rename = "type")]
    pub type_: String,
    #[serde(default)]
    pub payload: Value,
}

fn validate_run_snapshot(event: &RunEvent) -> Result<()> {
    let payload = event
        .payload
        .as_object()
        .ok_or_else(|| invalid("Invalid run snapshot."))?;
    const KEYS: &[&str] = &[
        "runId",
        "chatId",
        "reason",
        "epoch",
        "state",
        "pendingApprovalIds",
        "pendingQuestionIds",
        "approvals",
        "questions",
        "nextSequence",
        "replyText",
        "replyReasoning",
        "timeline",
    ];
    if payload.keys().any(|key| !KEYS.contains(&key.as_str())) {
        return Err(invalid("Invalid run snapshot fields."));
    }
    let next = payload.get("nextSequence").and_then(Value::as_u64);
    if next != event.sequence.checked_add(1) || next.is_none_or(|n| n > 9_007_199_254_740_991) {
        return Err(invalid("Invalid run snapshot cursor."));
    }
    for key in ["runId", "chatId"] {
        identifier(
            payload
                .get(key)
                .and_then(Value::as_str)
                .ok_or_else(|| invalid("Invalid run snapshot identity."))?,
        )?;
    }
    for (key, limit, required, empty) in [
        ("reason", 32, true, false),
        ("state", 32, false, false),
        ("replyText", 32_768, false, true),
        ("replyReasoning", 32_768, false, true),
    ] {
        match payload.get(key) {
            None if !required => {}
            Some(Value::String(text))
                if text.chars().count() <= limit && (empty || !text.is_empty()) => {}
            _ => return Err(invalid("Invalid run snapshot text.")),
        }
    }
    for key in ["pendingApprovalIds", "pendingQuestionIds"] {
        if let Some(value) = payload.get(key) {
            if !value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string))
            {
                return Err(invalid("Invalid run snapshot prompt identities."));
            }
        }
    }
    for key in ["approvals", "questions"] {
        if let Some(value) = payload.get(key) {
            if !value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object))
            {
                return Err(invalid("Invalid run snapshot prompts."));
            }
        }
    }
    // Detailed timeline grammar belongs to the consumer before rendering. The
    // transport only admits a bounded object, never null or another JSON type.
    if let Some(timeline) = payload.get("timeline") {
        if !timeline.is_object()
            || serde_json::to_vec(timeline).map_or(true, |bytes| bytes.len() > 128 * 1024)
        {
            return Err(invalid("Invalid run snapshot timeline."));
        }
    }
    Ok(())
}

/// Existing Remote v1 question grammar. Raw option labels remain wire identities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}
impl QuestionOption {
    /// The recommended suffix affects presentation only. Never send this display text as an answer.
    pub fn display_label(&self) -> &str {
        let suffix = "(recommended)";
        if self.label.len() >= suffix.len() {
            let split = self.label.len() - suffix.len();
            if self.label.is_char_boundary(split)
                && self.label[split..].eq_ignore_ascii_case(suffix)
            {
                let shown = self.label[..split].trim_end_matches(question_whitespace);
                if !shown.is_empty() {
                    return shown;
                }
            }
        }
        &self.label
    }
    pub fn recommended(&self) -> bool {
        self.display_label() != self.label
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Question {
    pub question: String,
    pub header: String,
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StreamQuestion {
    pub prompt_id: String,
    pub stream_id: String,
    pub chat_id: String,
    pub tool_call_id: String,
    pub questions: Vec<Question>,
    pub expires_at: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunQuestion {
    pub prompt_id: String,
    pub questions: Vec<Question>,
    pub tool_call_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
}
/// Local binding supplied by the owner of an already validated run event. The prompt
/// payload does not itself prove its run identity. This wrapper is never a wire DTO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunQuestionSnapshot {
    pub run_id: String,
    pub question: RunQuestion,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub enum QuestionAnswer {
    #[serde(rename = "option")]
    Option {
        #[serde(rename = "questionIndex")]
        question_index: usize,
        answer: String,
    },
    #[serde(rename = "custom")]
    Custom {
        #[serde(rename = "questionIndex")]
        question_index: usize,
        answer: String,
    },
    #[serde(rename = "multi")]
    Multi {
        #[serde(rename = "questionIndex")]
        question_index: usize,
        selected: Vec<String>,
    },
}
impl QuestionAnswer {
    pub fn question_index(&self) -> usize {
        match self {
            Self::Option { question_index, .. }
            | Self::Custom { question_index, .. }
            | Self::Multi { question_index, .. } => *question_index,
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionResponse {
    pub cancelled: bool,
    pub answers: Vec<QuestionAnswer>,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuestionReceipt {
    pub prompt_id: String,
    pub resolved_at: String,
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunQuestionReceipt {
    pub run_id: String,
    pub prompt_id: String,
    pub outcome: String,
    pub resolved_at: String,
}

// ECMAScript trim/\s, matching the shared question grammar, including BOM but not NEL.
fn question_whitespace(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}'
        | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
fn question_text(value: &str, max: usize) -> Result<String> {
    let value = value.trim_matches(question_whitespace);
    if value.is_empty() || value.chars().count() > max {
        return Err(invalid(
            "Question text is empty or exceeds its character limit.",
        ));
    }
    Ok(value.into())
}
fn question_date(value: &str) -> Result<()> {
    let bytes = value.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
    };
    let structure = bytes.len() >= 20
        && bytes.len() <= 64
        && digits(0..4)
        && digits(5..7)
        && digits(8..10)
        && digits(11..13)
        && digits(14..16)
        && digits(17..19)
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && &bytes[17..19] <= b"59".as_slice();
    if !structure {
        return Err(invalid(
            "Question date must be a bounded strict RFC 3339 instant.",
        ));
    }
    let mut end = 19;
    if bytes.get(end) == Some(&b'.') {
        end += 1;
        let start = end;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
        if start == end {
            return Err(invalid("Invalid question date fraction."));
        }
    }
    let zone = &bytes[end..];
    if !(zone == b"Z"
        || (zone.len() == 6
            && matches!(zone[0], b'+' | b'-')
            && zone[1..3].iter().all(u8::is_ascii_digit)
            && zone[3] == b':'
            && zone[4..6].iter().all(u8::is_ascii_digit)
            && &zone[1..3] <= b"23".as_slice()
            && &zone[4..6] <= b"59".as_slice()))
        || DateTime::parse_from_rfc3339(value).is_err()
    {
        return Err(invalid("Invalid question date."));
    }
    Ok(())
}
fn validate_questions(questions: &mut [Question]) -> Result<()> {
    if !(1..=4).contains(&questions.len()) {
        return Err(invalid("A questionnaire needs 1 to 4 questions."));
    }
    let mut seen_questions = std::collections::HashSet::new();
    for question in questions {
        question.question = question_text(&question.question, 1000)?;
        question.header = question_text(&question.header, 16)?;
        if !seen_questions.insert(question.question.clone())
            || !(2..=5).contains(&question.options.len())
        {
            return Err(invalid(
                "Questions must be unique and offer 2 to 5 options.",
            ));
        }
        let mut labels = std::collections::HashSet::new();
        for option in &mut question.options {
            option.label = question_text(&option.label, 60)?;
            option.description = question_text(&option.description, 2000)?;
            let display = option.display_label();
            if matches!(display, "Other" | "Type something." | "Next")
                || !labels.insert(display.to_owned())
            {
                return Err(invalid(
                    "Question option display labels must be unique and non-reserved.",
                ));
            }
        }
    }
    Ok(())
}
fn parse_question_value<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| invalid("Invalid question fields or types."))
}
fn validate_stream_question(question: &mut StreamQuestion, stream: &str, chat: &str) -> Result<()> {
    for id in [
        &question.prompt_id,
        &question.stream_id,
        &question.chat_id,
        &question.tool_call_id,
        stream,
        chat,
    ] {
        identifier(id)?;
    }
    if question.stream_id != stream || question.chat_id != chat {
        return Err(invalid(
            "The question belongs to a different stream or chat.",
        ));
    }
    validate_questions(&mut question.questions)?;
    question_date(&question.expires_at)
}
/// Parse an existing GET /streams/{id}/question response and bind both identities.
pub fn parse_stream_question(
    value: Value,
    stream: &str,
    chat: &str,
) -> Result<Option<StreamQuestion>> {
    identifier(stream)?;
    identifier(chat)?;
    let object = value
        .as_object()
        .ok_or_else(|| invalid("Invalid question snapshot."))?;
    if object.len() != 1 || !object.contains_key("question") {
        return Err(invalid("Invalid question snapshot fields."));
    }
    if object["question"].is_null() {
        return Ok(None);
    }
    let mut question: StreamQuestion = parse_question_value(object["question"].clone())?;
    validate_stream_question(&mut question, stream, chat)?;
    Ok(Some(question))
}
/// Run question_required/snapshot entries have no run/chat ID. The caller must
/// validate the surrounding event before binding this local run ID. No GET route exists.
pub fn parse_run_question(value: Value, expected_run_id: &str) -> Result<RunQuestionSnapshot> {
    identifier(expected_run_id)?;
    // Explicit null is not an omitted optional expiry in Remote v1.
    if value.get("expiresAt").is_some_and(Value::is_null) {
        return Err(invalid(
            "Run question expiry must be omitted or a valid instant.",
        ));
    }
    let mut question: RunQuestion = parse_question_value(value)?;
    identifier(&question.prompt_id)?;
    identifier(&question.tool_call_id)?;
    validate_questions(&mut question.questions)?;
    if let Some(date) = &question.expires_at {
        question_date(date)?;
    }
    Ok(RunQuestionSnapshot {
        run_id: expected_run_id.into(),
        question,
    })
}
/// Omitted question indices are skipped. Cancellation is a distinct valid outcome;
/// any supplied answers must still match the prompt even when cancelled is true.
pub fn parse_question_response(value: Value, questions: &[Question]) -> Result<QuestionResponse> {
    let mut prompt = questions.to_vec();
    validate_questions(&mut prompt)?;
    let mut response: QuestionResponse = parse_question_value(value)?;
    if response.answers.len() > prompt.len() {
        return Err(invalid("Too many question answers."));
    }
    let mut seen = std::collections::HashSet::new();
    for answer in &mut response.answers {
        let index = answer.question_index();
        let question = prompt
            .get(index)
            .ok_or_else(|| invalid("Question answer index is outside this prompt."))?;
        if !seen.insert(index) {
            return Err(invalid("A question may be answered only once."));
        }
        let has = |label: &str| question.options.iter().any(|o| o.label == label);
        match answer {
            QuestionAnswer::Option { answer, .. } if !question.multi_select => {
                *answer = question_text(answer, 60)?;
                if !has(answer) {
                    return Err(invalid("The selected option is not in this question."));
                }
            }
            QuestionAnswer::Custom { answer, .. } => *answer = question_text(answer, 4000)?,
            QuestionAnswer::Multi { selected, .. } if question.multi_select => {
                let unique: std::collections::HashSet<_> = selected.iter().collect();
                if selected.is_empty()
                    || selected.len() > 5
                    || unique.len() != selected.len()
                    || selected.iter().any(|s| !has(s))
                {
                    return Err(invalid(
                        "Select unique raw option labels from this question.",
                    ));
                }
            }
            _ => return Err(invalid("The answer kind does not match this question.")),
        }
    }
    Ok(response)
}
fn question_body(response: &QuestionResponse, questions: &[Question]) -> Result<Value> {
    let value =
        serde_json::to_value(response).map_err(|_| invalid("Invalid question response."))?;
    serde_json::to_value(parse_question_response(value, questions)?)
        .map_err(|_| invalid("Invalid question response."))
}
fn validate_question_receipt(receipt: &QuestionReceipt, prompt: &str) -> Result<()> {
    identifier(&receipt.prompt_id)?;
    if receipt.prompt_id != prompt {
        return Err(invalid("The host acknowledged a different question."));
    }
    question_date(&receipt.resolved_at)
}
fn validate_run_question_receipt(
    receipt: &RunQuestionReceipt,
    run: &str,
    prompt: &str,
) -> Result<()> {
    identifier(&receipt.run_id)?;
    identifier(&receipt.prompt_id)?;
    if receipt.run_id != run
        || receipt.prompt_id != prompt
        || !matches!(receipt.outcome.as_str(), "answered" | "expired")
    {
        return Err(invalid(
            "The host acknowledged a different run/question or unsupported outcome.",
        ));
    }
    question_date(&receipt.resolved_at)
}

#[derive(Debug)]
struct PinnedVerifier {
    inner: Arc<WebPkiServerVerifier>,
    pin: Option<Vec<u8>>,
    sealed_bootstrap: bool,
}
impl ServerCertVerifier for PinnedVerifier {
    fn verify_server_cert(
        &self,
        end: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        if !self.sealed_bootstrap {
            self.inner.verify_server_cert(end, chain, name, ocsp, now)?;
        }
        if let Some(pin) = &self.pin {
            let (_, cert) = x509_parser::parse_x509_certificate(end.as_ref())
                .map_err(|_| rustls::Error::General("Invalid server certificate".into()))?;
            if Sha256::digest(cert.tbs_certificate.subject_pki.raw).as_slice() != pin.as_slice() {
                return Err(rustls::Error::General("Server identity changed".into()));
            }
        }
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}
fn endpoint(value: &str) -> Result<()> {
    let raw_path = value
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'));
    if !raw_path.is_some_and(|(authority, path)| !authority.is_empty() && path == "api/aiden/v1") {
        return Err(invalid(
            "Use the complete canonical HTTPS Aiden v1 endpoint.",
        ));
    }
    let u = reqwest::Url::parse(value)
        .map_err(|_| invalid("Enter the complete HTTPS Aiden host endpoint."))?;
    if value.len() > 2048
        || u.scheme() != "https"
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/api/aiden/v1"
        || value.contains('%')
        || !value.starts_with("https://")
    {
        return Err(invalid(
            "Use https://HOST:PORT/api/aiden/v1 without a query or trailing slash.",
        ));
    }
    Ok(())
}
fn fingerprint(pin: &str) -> Result<Vec<u8>> {
    let raw = pin
        .strip_prefix("sha256/")
        .ok_or_else(|| invalid("Invalid host fingerprint."))?;
    let bytes = STANDARD
        .decode(raw)
        .map_err(|_| invalid("Invalid host fingerprint."))?;
    if bytes.len() != 32 || STANDARD.encode(&bytes) != raw {
        return Err(invalid("Invalid host fingerprint."));
    }
    Ok(bytes)
}
fn http(trust: Option<&Trust>, pin: Option<&str>, sealed_bootstrap: bool) -> Result<Http> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = rustls::RootCertStore::empty();
    match trust {
        Some(t) if t.mode == "private-ca" => {
            let der = STANDARD
                .decode(
                    t.ca_certificate_der_base64
                        .as_deref()
                        .ok_or_else(|| invalid("Missing pairing CA certificate."))?,
                )
                .map_err(|_| invalid("Invalid pairing CA certificate."))?;
            if der.len() > 4096 {
                return Err(invalid("Pairing certificate is too large."));
            }
            roots
                .add(CertificateDer::from(der))
                .map_err(|_| invalid("Invalid pairing CA certificate."))?;
        }
        Some(t) if t.mode != "system" || t.ca_certificate_der_base64.is_some() => {
            return Err(invalid("Unsupported pairing trust policy."));
        }
        _ => {
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
        }
    }
    let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .build()
        .map_err(network)?;
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(network)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedVerifier {
            inner: verifier,
            pin: pin.map(fingerprint).transpose()?,
            sealed_bootstrap,
        }))
        .with_no_client_auth();
    Http::builder()
        .use_preconfigured_tls(config)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(45))
        .build()
        .map_err(network)
}
fn bounded(mut response: Response, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response
        .by_ref()
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(network)?;
    if bytes.len() as u64 > max {
        return Err(invalid("The host response exceeded the client limit."));
    }
    Ok(bytes)
}
fn decode<T: DeserializeOwned>(response: Response, expected: &[u16], max: u64) -> Result<T> {
    let status = response.status().as_u16();
    let bytes = bounded(response, max)?;
    if !expected.contains(&status) {
        let value: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        let body = value.get("error").unwrap_or(&value);
        return Err(RemoteError {
            status: Some(status),
            code: body["code"].as_str().unwrap_or("server_error").into(),
            message: match status {
                401 | 403 => "The host refused access. Check the paired device and permissions.",
                409 => "The host state changed. Refresh before trying again.",
                429 => "The host is busy. Wait before retrying.",
                _ => "The host could not complete this request.",
            }
            .into(),
        });
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| invalid("The host returned an unsupported response."))
}
fn expires(raw: &str) -> Result<()> {
    let date = DateTime::parse_from_rfc3339(raw).map_err(|_| invalid("Invalid pairing expiry."))?;
    let remaining = date.signed_duration_since(Utc::now()).num_seconds();
    if !(1..=300).contains(&remaining) {
        return Err(invalid(
            "The pairing window expired. Open Add device again.",
        ));
    }
    Ok(())
}
fn identifier(id: &str) -> Result<()> {
    if id.is_empty()
        || matches!(id, "." | "..")
        || id.len() > 128
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
    {
        return Err(invalid("Invalid remote identifier."));
    }
    Ok(())
}
fn manual_payload(endpoint_url: &str, code: &str) -> Result<PairPayload> {
    endpoint(endpoint_url)?;
    if !code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b' ' || b == b'-')
    {
        return Err(invalid("Enter the 20-character setup code."));
    }
    let code = code.replace([' ', '-'], "").to_ascii_uppercase();
    if code.len() != 20
        || !code
            .bytes()
            .all(|b| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&b))
    {
        return Err(invalid("Enter the 20-character setup code."));
    }
    // This one client sends no secret, cookie, bearer, or setup code. AES-GCM authenticates
    // the returned trust envelope before any authenticated TLS connection is constructed.
    let sealed: Value = decode(
        http(None, None, true)?
            .post(format!("{endpoint_url}/pairing/manual-bootstrap"))
            .json(&json!({}))
            .send()
            .map_err(network)?,
        &[200],
        8192,
    )?;
    let get = |key: &str| {
        sealed[key]
            .as_str()
            .ok_or_else(|| invalid("Invalid sealed pairing response."))
    };
    if get("kind")? != "aiden-manual-pairing-v1" || sealed["protocolVersion"] != 1 {
        return Err(invalid("Unsupported pairing bootstrap."));
    }
    let session = get("sessionId")?;
    if !session.starts_with("pairing_") || session.len() != 40 {
        return Err(invalid("Invalid pairing session."));
    }
    identifier(session)?;
    let expiry = get("expiresAt")?;
    expires(expiry)?;
    let bin = |key: &str, len: Option<usize>| -> Result<Vec<u8>> {
        let raw = get(key)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(raw)
            .map_err(|_| invalid("Invalid sealed pairing response."))?;
        if URL_SAFE_NO_PAD.encode(&bytes) != raw || len.is_some_and(|n| bytes.len() != n) {
            return Err(invalid("Invalid sealed pairing response."));
        }
        Ok(bytes)
    };
    let salt = bin("salt", Some(16))?;
    let nonce = bin("nonce", Some(12))?;
    let mut ciphertext = bin("ciphertext", None)?;
    if ciphertext.is_empty() || ciphertext.len() > 4096 {
        return Err(invalid("Invalid sealed pairing size."));
    }
    ciphertext.extend(bin("tag", Some(16))?);
    let mut key = [0u8; 32];
    hkdf::Hkdf::<Sha256>::new(Some(&salt), code.as_bytes())
        .expand(
            format!("aiden-manual-pairing-v1\n{session}").as_bytes(),
            &mut key,
        )
        .map_err(network)?;
    let plain = Aes256Gcm::new_from_slice(&key)
        .map_err(network)?
        .decrypt(
            aes_gcm::Nonce::from_slice(&nonce),
            Payload {
                msg: &ciphertext,
                aad: format!("aiden-manual-pairing-v1\n{session}\n{expiry}").as_bytes(),
            },
        )
        .map_err(|_| {
            invalid(
                "The setup code did not authenticate this host. Check the code and pairing window.",
            )
        })?;
    let payload: PairPayload =
        serde_json::from_slice(&plain).map_err(|_| invalid("Invalid pairing payload."))?;
    if payload.bootstrap.endpoint != endpoint_url || payload.bootstrap.expires_at != expiry {
        return Err(invalid("The pairing host or expiry does not match."));
    }
    Ok(payload)
}

#[derive(Clone)]
pub struct Client {
    http: Http,
    connection: Connection,
    token: String,
}
impl Client {
    pub fn pair(input: PairInput, device_name: &str) -> Result<(Connection, String)> {
        if device_name.trim().is_empty() || device_name.len() > 80 {
            return Err(invalid("Enter a device name of 1 to 80 characters."));
        }
        let payload = match input {
            PairInput::Payload(raw) => {
                if raw.len() > 4096 {
                    return Err(invalid("Pairing payload is too large."));
                }
                serde_json::from_str::<PairPayload>(&raw)
                    .map_err(|_| invalid("Paste the complete Aiden pairing payload JSON."))?
            }
            PairInput::Manual { endpoint, code } => manual_payload(&endpoint, &code)?,
        };
        let b = &payload.bootstrap;
        endpoint(&b.endpoint)?;
        fingerprint(&b.server_spki_sha256)?;
        expires(&b.expires_at)?;
        identifier(&b.instance_id)?;
        if payload.kind != "aiden-pairing-v1"
            || b.protocol_version != 1
            || URL_SAFE_NO_PAD
                .decode(&b.secret)
                .map(|s| s.len() != 32)
                .unwrap_or(true)
        {
            return Err(invalid("Invalid or unsupported pairing payload."));
        }
        let transport = http(Some(&payload.trust), Some(&b.server_spki_sha256), false)?;
        let e:Exchange=decode(transport.post(format!("{}/pairing/exchange",b.endpoint)).json(&json!({"secret":b.secret,"deviceName":device_name,"deviceType":"mac","clientVersion":"rune-0.1.0","acceptsDisplayName":true,"acceptsProgressCapabilities":true})).send().map_err(network)?,&[200],16384)?;
        if e.protocol_version != 1
            || e.instance_id != b.instance_id
            || e.endpoint != b.endpoint
            || e.server_spki_sha256 != b.server_spki_sha256
            || e.credential.len() < 32
            || e.credential.len() > 512
        {
            return Err(invalid(
                "The host identity or pairing receipt does not match.",
            ));
        }
        identifier(&e.device_id)?;
        Ok((
            Connection {
                endpoint: e.endpoint,
                instance_id: e.instance_id,
                device_id: e.device_id,
                display_name: e.display_name.unwrap_or_else(|| "Aiden host".into()),
                server_spki_sha256: e.server_spki_sha256,
                trust: payload.trust,
                capabilities: e.capabilities,
            },
            e.credential,
        ))
    }
    pub fn new(connection: Connection, token: String) -> Result<Self> {
        endpoint(&connection.endpoint)?;
        if token.is_empty() || token.len() > 512 {
            return Err(invalid(
                "Missing device credential. Pair this client again.",
            ));
        }
        Ok(Self {
            http: http(
                Some(&connection.trust),
                Some(&connection.server_spki_sha256),
                false,
            )?,
            connection,
            token,
        })
    }
    fn request(&self, method: Method, path: &str) -> reqwest::blocking::RequestBuilder {
        self.http
            .request(method, format!("{}{path}", self.connection.endpoint))
            .bearer_auth(&self.token)
            .header("Aiden-Protocol-Version", "1")
    }
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        decode(
            self.request(Method::GET, path).send().map_err(network)?,
            &[200],
            16 * 1024 * 1024,
        )
    }
    fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: Value,
        key: &str,
        status: &[u16],
    ) -> Result<T> {
        identifier(key)?;
        decode(
            self.request(Method::POST, path)
                .header("Idempotency-Key", key)
                .json(&body)
                .send()
                .map_err(network)?,
            status,
            16 * 1024 * 1024,
        )
    }
    pub fn connection(&self) -> &Connection {
        &self.connection
    }
    pub fn server(&self) -> Result<Server> {
        let s: Server = self.get("/server")?;
        if s.protocol_version != 1 || s.instance_id != self.connection.instance_id {
            return Err(invalid("The paired host identity changed. Pair again."));
        }
        Ok(s)
    }
    pub fn workspaces(&self) -> Result<Vec<Workspace>> {
        #[derive(Deserialize)]
        struct List {
            workspaces: Vec<Workspace>,
        }
        Ok(self.get::<List>("/workspaces")?.workspaces)
    }
    pub fn chats(&self, workspace_id: &str) -> Result<Vec<Chat>> {
        identifier(workspace_id)?;
        #[derive(Deserialize)]
        struct List {
            chats: Vec<Chat>,
        }
        Ok(self
            .get::<List>(&format!("/chats?workspaceId={workspace_id}"))?
            .chats)
    }
    pub fn chat(&self, id: &str) -> Result<Chat> {
        identifier(id)?;
        let chat: Chat = self.get(&format!("/chats/{id}"))?;
        if chat.id != id {
            return Err(invalid("The host returned a different chat."));
        }
        Ok(chat)
    }
    pub fn models(&self) -> Result<Vec<Provider>> {
        #[derive(Deserialize)]
        struct List {
            providers: Vec<Provider>,
        }
        Ok(self.get::<List>("/models")?.providers)
    }
    pub fn create_chat(
        &self,
        workspace: &str,
        provider: Option<&str>,
        model: Option<&str>,
        key: &str,
    ) -> Result<Chat> {
        identifier(workspace)?;
        let mut body = json!({"workspaceId":workspace});
        if let Some(p) = provider {
            body["providerId"] = json!(p);
        }
        if let Some(m) = model {
            body["modelId"] = json!(m);
        }
        self.post("/chats", body, key, &[201])
    }
    pub fn start_turn(
        &self,
        chat: &str,
        text: &str,
        provider: Option<&str>,
        model: Option<&str>,
        key: &str,
    ) -> Result<TurnReceipt> {
        identifier(chat)?;
        if text.trim().is_empty() || text.len() > 256 * 1024 {
            return Err(invalid("Enter a message within the host's text limit."));
        }
        let mut body = json!({"text":text});
        if let Some(p) = provider {
            body["providerId"] = json!(p);
        }
        if let Some(m) = model {
            body["modelId"] = json!(m);
        }
        self.post(&format!("/chats/{chat}/turns"), body, key, &[202])
    }
    pub fn cancel_stream(&self, id: &str, key: &str) -> Result<Value> {
        identifier(id)?;
        self.post(&format!("/streams/{id}/cancel"), json!({}), key, &[202])
    }
    pub fn stream_status(&self, id: &str) -> Result<Value> {
        identifier(id)?;
        self.get(&format!("/streams/{id}"))
    }
    /// Read the authoritative pending stream question once. A null question is settled/absent.
    pub fn stream_question(&self, stream: &str, chat: &str) -> Result<Option<StreamQuestion>> {
        identifier(stream)?;
        identifier(chat)?;
        parse_stream_question(
            self.get(&format!("/streams/{stream}/question"))?,
            stream,
            chat,
        )
    }
    /// Validate against the caller's bound prompt before any write. The caller retains
    /// the same key and immutable intent after an uncertain result; this method never retries.
    pub fn respond_question(
        &self,
        stream: &str,
        chat: &str,
        prompt_id: &str,
        pending: &StreamQuestion,
        response: &QuestionResponse,
        key: &str,
    ) -> Result<QuestionReceipt> {
        identifier(prompt_id)?;
        let mut pending = pending.clone();
        validate_stream_question(&mut pending, stream, chat)?;
        if pending.prompt_id != prompt_id {
            return Err(invalid("The pending question identity changed."));
        }
        let body = question_body(response, &pending.questions)?;
        let receipt: QuestionReceipt = self.post(
            &format!("/questions/{prompt_id}/respond"),
            body,
            key,
            &[200],
        )?;
        validate_question_receipt(&receipt, prompt_id)?;
        Ok(receipt)
    }
    /// The run binding comes from the caller's validated event, never from colocation
    /// or fields invented inside the prompt payload. Expiry remains host-owned.
    pub fn respond_run_question(
        &self,
        run: &str,
        prompt_id: &str,
        pending: &RunQuestionSnapshot,
        response: &QuestionResponse,
        key: &str,
    ) -> Result<RunQuestionReceipt> {
        identifier(run)?;
        identifier(prompt_id)?;
        if pending.run_id != run || pending.question.prompt_id != prompt_id {
            return Err(invalid("The pending run/question identity changed."));
        }
        let value = serde_json::to_value(&pending.question)
            .map_err(|_| invalid("Invalid run question."))?;
        let pending = parse_run_question(value, run)?;
        let body = question_body(response, &pending.question.questions)?;
        let receipt: RunQuestionReceipt = self.post(
            &format!("/runs/{run}/questions/{prompt_id}/respond"),
            body,
            key,
            &[200],
        )?;
        validate_run_question_receipt(&receipt, run, prompt_id)?;
        Ok(receipt)
    }
    pub fn stream_approval(&self, id: &str) -> Result<Value> {
        identifier(id)?;
        self.get(&format!("/streams/{id}/approval"))
    }
    pub fn respond_approval(&self, id: &str, decision: &str, key: &str) -> Result<Value> {
        identifier(id)?;
        decision_valid(decision)?;
        self.post(
            &format!("/approvals/{id}/respond"),
            json!({"decision":decision}),
            key,
            &[200],
        )
    }
    pub fn cancel_run(&self, id: &str, key: &str) -> Result<Value> {
        identifier(id)?;
        self.post(&format!("/runs/{id}/cancel"), json!({}), key, &[202])
    }
    pub fn respond_run_approval(
        &self,
        run: &str,
        id: &str,
        decision: &str,
        key: &str,
    ) -> Result<Value> {
        identifier(run)?;
        identifier(id)?;
        decision_valid(decision)?;
        self.post(
            &format!("/runs/{run}/approvals/{id}/respond"),
            json!({"decision":decision}),
            key,
            &[200],
        )
    }
    pub fn stream_events(
        &self,
        id: &str,
        after: u64,
        callback: impl FnMut(StreamEvent) -> bool,
    ) -> Result<()> {
        self.stream_events_cancellable(id, after, &AtomicBool::new(false), callback)
    }
    pub fn stream_events_cancellable(
        &self,
        id: &str,
        after: u64,
        cancel: &AtomicBool,
        mut callback: impl FnMut(StreamEvent) -> bool,
    ) -> Result<()> {
        identifier(id)?;
        let mut sequence = after;
        self.events_cancellable(
            &format!("/streams/{id}/events"),
            after,
            cancel,
            false,
            |value| {
                let e: StreamEvent =
                    serde_json::from_value(value).map_err(|_| invalid("Invalid stream event."))?;
                if e.protocol_version != 1 || e.stream_id != id || e.sequence == 0 {
                    return Err(invalid("Stream identity changed."));
                }
                if e.sequence <= sequence {
                    return Ok(true);
                }
                if e.terminal != matches!(e.type_.as_str(), "done" | "error" | "cancelled") {
                    return Err(invalid(
                        "Unsupported stream terminal event. Refresh the chat.",
                    ));
                }
                sequence = e.sequence;
                let terminal = e.terminal;
                Ok(callback(e) && !terminal)
            },
        )
    }
    pub fn current_run_events(
        &self,
        chat: &str,
        callback: impl FnMut(RunEvent) -> bool,
    ) -> Result<()> {
        self.current_run_events_cancellable(chat, &AtomicBool::new(false), callback)
    }
    pub fn current_run_events_cancellable(
        &self,
        chat: &str,
        cancel: &AtomicBool,
        callback: impl FnMut(RunEvent) -> bool,
    ) -> Result<()> {
        identifier(chat)?;
        self.read_run(
            &format!("/chats/{chat}/runs/current/events"),
            None,
            Some(chat),
            0,
            cancel,
            callback,
        )
    }
    pub fn run_events(
        &self,
        id: &str,
        after: u64,
        callback: impl FnMut(RunEvent) -> bool,
    ) -> Result<()> {
        self.run_events_cancellable(id, after, &AtomicBool::new(false), callback)
    }
    pub fn run_events_cancellable(
        &self,
        id: &str,
        after: u64,
        cancel: &AtomicBool,
        callback: impl FnMut(RunEvent) -> bool,
    ) -> Result<()> {
        identifier(id)?;
        self.read_run(
            &format!("/runs/{id}/events"),
            Some(id),
            None,
            after,
            cancel,
            callback,
        )
    }
    fn read_run(
        &self,
        path: &str,
        id: Option<&str>,
        chat: Option<&str>,
        after: u64,
        cancel: &AtomicBool,
        mut callback: impl FnMut(RunEvent) -> bool,
    ) -> Result<()> {
        let mut identity = id.map(str::to_owned);
        let mut chat_identity = chat.map(str::to_owned);
        let mut sequence = after;
        self.events_cancellable(path, after, cancel, true, |value| {
            let terminal = value.get("terminal").and_then(Value::as_bool);
            let e: RunEvent =
                serde_json::from_value(value).map_err(|_| invalid("Invalid run event."))?;
            let snapshot = e.type_ == "snapshot";
            identifier(&e.run_id)?;
            if e.protocol_version != 1
                || (e.sequence == 0 && !snapshot)
                || e.sequence > 9_007_199_254_740_991
                || identity.as_ref().is_some_and(|s| s != &e.run_id)
            {
                return Err(invalid("Run identity changed."));
            }
            if terminal
                != Some(matches!(
                    e.type_.as_str(),
                    "done" | "error" | "cancelled" | "run.ended"
                ))
            {
                return Err(invalid("Invalid run terminal event."));
            }
            if !e.payload.is_object() {
                return Err(invalid("Invalid run event payload."));
            }
            if snapshot {
                validate_run_snapshot(&e)?;
            }
            for field in ["runId", "chatId"] {
                if let Some(value) = e.payload.get(field) {
                    let value = value
                        .as_str()
                        .ok_or_else(|| invalid("Invalid run payload identity."))?;
                    identifier(value)?;
                    if (field == "runId" && value != e.run_id)
                        || (field == "chatId"
                            && chat_identity.as_ref().is_some_and(|chat| chat != value))
                    {
                        return Err(invalid("Run payload identity changed."));
                    }
                    if field == "chatId" {
                        chat_identity.get_or_insert(value.to_owned());
                    }
                } else if matches!(e.type_.as_str(), "snapshot" | "run.started" | "run.ended") {
                    return Err(invalid("Missing run payload identity."));
                }
            }
            identity.get_or_insert(e.run_id.clone());
            // A snapshot replaces the projection and may rewind its cursor.
            // Only ordinary deltas must advance; run.ended repeats the last one.
            if !snapshot
                && (e.sequence < sequence || (e.sequence == sequence && e.type_ != "run.ended"))
            {
                return Ok(true);
            }
            sequence = e.sequence;
            let ended = e.type_ == "run.ended";
            Ok(callback(e) && !ended)
        })
    }
    fn events_cancellable(
        &self,
        path: &str,
        after: u64,
        cancel: &AtomicBool,
        run_checkpoint: bool,
        callback: impl FnMut(Value) -> Result<bool>,
    ) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let request = self
            .request(Method::GET, path)
            .query(&[("after", after)])
            .header("Accept", "text/event-stream")
            .header("Last-Event-ID", after.to_string());
        let request = if run_checkpoint {
            request.header("Aiden-Run-Checkpoint", "1")
        } else {
            request
        };
        let response = request.send().map_err(network)?;
        if response.status().as_u16() == 204 {
            return Ok(());
        }
        if path.contains("/runs/current/") && response.status().as_u16() == 404 {
            return match decode::<Value>(response, &[200], 32768) {
                Err(e) if e.code == "run_gone" => Ok(()),
                Err(e) => Err(e),
                Ok(_) => Err(invalid("Invalid absent-run response.")),
            };
        }
        if response.status().as_u16() != 200 {
            return decode::<Value>(response, &[200], 32768).map(|_| ());
        }
        if !response
            .headers()
            .get("content-type")
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| s.starts_with("text/event-stream"))
        {
            return Err(invalid("The host did not return an event stream."));
        }
        parse_sse_cancellable(BufReader::new(response), cancel, callback)
    }
}
fn decision_valid(decision: &str) -> Result<()> {
    if !["allow", "deny"].contains(&decision) {
        return Err(invalid("Choose Allow once or Deny."));
    }
    Ok(())
}
#[cfg(test)]
fn parse_sse(reader: impl BufRead, callback: impl FnMut(Value) -> Result<bool>) -> Result<()> {
    parse_sse_cancellable(reader, &AtomicBool::new(false), callback)
}
fn parse_sse_cancellable(
    reader: impl BufRead,
    cancel: &AtomicBool,
    mut callback: impl FnMut(Value) -> Result<bool>,
) -> Result<()> {
    let mut reader = reader;
    let mut line = Vec::new();
    let mut data = String::new();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        line.clear();
        let read = reader
            .by_ref()
            .take(1024 * 1024 + 1)
            .read_until(b'\n', &mut line)
            .map_err(network)?;
        if read == 0 {
            return Err(invalid(
                "The event stream disconnected. Reconnect to refresh its state.",
            ));
        }
        if line.len() > 1024 * 1024 {
            return Err(invalid("The event frame exceeded the client limit."));
        }
        let line = std::str::from_utf8(&line)
            .map_err(|_| invalid("Invalid event encoding."))?
            .trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            if !data.is_empty() {
                let event = serde_json::from_str(data.trim_end_matches('\n'))
                    .map_err(|_| invalid("Invalid event JSON."))?;
                data.clear();
                if !callback(event)? {
                    return Ok(());
                }
            }
        } else if let Some(value) = line.strip_prefix("data:") {
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
            data.push('\n');
            if data.len() > 1024 * 1024 {
                return Err(invalid("The event frame exceeded the client limit."));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, net::TcpListener, thread};

    fn connection(endpoint: String, trust: Trust, pin: String) -> Connection {
        Connection {
            endpoint,
            trust,
            server_spki_sha256: pin,
            instance_id: "instance_fixture".into(),
            device_id: "device_fixture".into(),
            display_name: "Fixture host".into(),
            capabilities: vec!["chat:read".into(), "chat:write".into()],
        }
    }
    #[test]
    fn endpoints_require_complete_https_and_reject_userinfo_and_redirect_shapes() {
        assert!(endpoint("https://aiden.local:7443/api/aiden/v1").is_ok());
        for value in [
            "http://aiden.local:7443/api/aiden/v1",
            "https://aiden.local/api/aiden/v1/",
            "https://user:secret@aiden.local/api/aiden/v1",
            "https://aiden.local/api/aiden/v1?x=1",
            "https://aiden.local/api/aiden/v1#token",
            "https://aiden.local/extra/../api/aiden/v1",
        ] {
            assert!(endpoint(value).is_err(), "{value}");
        }
    }
    #[test]
    fn sse_supports_crlf_comments_multiline_and_explicit_terminal() {
        let input=b": heartbeat\r\nid: 1\r\nevent: text_delta\r\ndata: {\r\ndata: \"sequence\":1,\"text\":\"hello\"}\r\n\r\ndata: {\"terminal\":true}\n\n";
        let mut values = Vec::new();
        parse_sse(Cursor::new(input), |v| {
            let terminal = v["terminal"] == true;
            values.push(v);
            Ok(!terminal)
        })
        .unwrap();
        assert_eq!(values.len(), 2);
        assert_eq!(values[0]["text"], "hello");
        assert_eq!(values[1]["terminal"], true);
    }
    #[test]
    fn sse_rejects_unexpected_eof_and_oversized_frames() {
        assert!(parse_sse(Cursor::new(b"data: {}\n\n"), |_| Ok(true)).is_err());
        let huge = format!("data: {}\n", "x".repeat(1024 * 1024));
        assert!(
            parse_sse(Cursor::new(huge), |_| panic!(
                "oversized event must not publish"
            ))
            .is_err()
        );
    }
    #[test]
    fn cancelled_stream_exits_before_reading_or_publishing() {
        parse_sse_cancellable(Cursor::new(b"invalid"), &AtomicBool::new(true), |_| {
            panic!("cancelled event must not publish")
        })
        .unwrap();
    }
    #[test]
    fn pair_code_rejects_invalid_characters_before_any_network() {
        assert!(
            manual_payload("https://aiden.local/api/aiden/v1", "OOOOOOOOOOOOOOOOOOOO").is_err()
        );
        assert!(manual_payload("https://aiden.local/api/aiden/v1", "🔑").is_err());
    }

    pub(super) struct Fixture {
        pub(super) connection: Connection,
        pub(super) config: Arc<rustls::ServerConfig>,
        pub(super) listener: TcpListener,
    }
    pub(super) fn fixture() -> Fixture {
        let certified = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let der = certified.cert.der().to_vec();
        let (_, parsed) = x509_parser::parse_x509_certificate(&der).unwrap();
        let pin = format!(
            "sha256/{}",
            STANDARD.encode(Sha256::digest(parsed.tbs_certificate.subject_pki.raw))
        );
        let key =
            rustls::pki_types::PrivatePkcs8KeyDer::from(certified.signing_key.serialize_der());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![CertificateDer::from(der.clone())], key.into())
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "https://localhost:{}/api/aiden/v1",
            listener.local_addr().unwrap().port()
        );
        Fixture {
            connection: connection(
                endpoint,
                Trust {
                    mode: "private-ca".into(),
                    ca_certificate_der_base64: Some(STANDARD.encode(der)),
                },
                pin,
            ),
            config: Arc::new(config),
            listener,
        }
    }
    pub(super) fn read_request(stream: &mut impl Read) -> String {
        let mut request = Vec::new();
        let mut byte = [0];
        while !request.ends_with(b"\r\n\r\n") {
            assert!(stream.read(&mut byte).unwrap() > 0);
            request.push(byte[0]);
            assert!(request.len() < 32768);
        }
        let text = String::from_utf8(request).unwrap();
        let length = text
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")
                    .map(|s| s.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        text + &String::from_utf8(body).unwrap()
    }
    pub(super) fn respond(stream: &mut impl std::io::Write, status: &str, kind: &str, body: &str) {
        write!(stream,"HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        stream.flush().unwrap();
    }

    fn run_frame(sequence: u64, kind: &str, payload: Value) -> Value {
        json!({"protocolVersion":1,"streamId":"run_fixture","sequence":sequence,
            "timestamp":"2026-11-07T12:00:00Z","type":kind,
            "terminal":matches!(kind,"done"|"error"|"cancelled"|"run.ended"),"payload":payload})
    }
    fn checkpoint(sequence: u64) -> Value {
        run_frame(
            sequence,
            "snapshot",
            json!({"runId":"run_fixture","chatId":"chat_fixture",
            "reason":"gap","epoch":"epoch_fixture","state":"working","pendingApprovalIds":[],
            "pendingQuestionIds":[],"approvals":[],"questions":[],"nextSequence":sequence+1,
            "replyText":"Existing reply 🙂","replyReasoning":"Checking"}),
        )
    }
    fn run_feed(
        frames: Vec<Value>,
        current: bool,
        after: u64,
    ) -> (Result<Vec<RunEvent>>, String, usize) {
        let f = fixture();
        let client = Client::new(f.connection.clone(), "fixture-bearer-not-real".into()).unwrap();
        let body = frames
            .iter()
            .map(|v| format!("data: {v}\n\n"))
            .collect::<String>();
        let server = thread::spawn(move || {
            let (socket, _) = f.listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut stream =
                rustls::StreamOwned::new(rustls::ServerConnection::new(f.config).unwrap(), socket);
            let request = read_request(&mut stream);
            respond(&mut stream, "200 OK", "text/event-stream", &body);
            request
        });
        let mut events = Vec::new();
        let result = if current {
            client.current_run_events("chat_fixture", |e| {
                events.push(e);
                true
            })
        } else {
            client.run_events("run_fixture", after, |e| {
                events.push(e);
                true
            })
        };
        let published = events.len();
        (result.map(|_| events), server.join().unwrap(), published)
    }
    #[test]
    fn run_checkpoint_both_routes_opt_in_without_changing_cursor_or_identity() {
        for (current, after) in [(true, 0), (false, 89)] {
            let end = run_frame(
                91,
                "run.ended",
                json!({"runId":"run_fixture","chatId":"chat_fixture","state":"done"}),
            );
            let (result, request, _) = run_feed(vec![checkpoint(90), end], current, after);
            let events = result.unwrap();
            assert_eq!(
                events.iter().map(|e| e.sequence).collect::<Vec<_>>(),
                vec![90, 91]
            );
            assert_eq!(events[0].payload["replyText"], "Existing reply 🙂");
            let path = if current {
                "/chats/chat_fixture/runs/current/events"
            } else {
                "/runs/run_fixture/events"
            };
            assert!(request.starts_with(&format!("GET /api/aiden/v1{path}?after={after} ")));
            let lower = request.to_ascii_lowercase();
            assert!(
                lower.contains("\r\naiden-run-checkpoint: 1\r\n"),
                "{request}"
            );
            assert!(lower.contains(&format!("\r\nlast-event-id: {after}\r\n")));
        }
    }
    #[test]
    fn run_checkpoint_zero_snapshot_rewinds_but_deltas_stay_monotonic_and_equal_end_settles() {
        let text = run_frame(1, "text_delta", json!({"text":"Next"}));
        let frames = vec![
            checkpoint(0),
            text.clone(),
            text.clone(),
            checkpoint(0),
            text.clone(),
            run_frame(2, "text_delta", json!({"text":" later"})),
            text,
            run_frame(3, "done", json!({})),
            run_frame(
                3,
                "run.ended",
                json!({"runId":"run_fixture","chatId":"chat_fixture","state":"done"}),
            ),
        ];
        let (result, _, _) = run_feed(frames, true, 0);
        let events = result.unwrap();
        assert_eq!(
            events
                .iter()
                .map(|e| (e.sequence, e.type_.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (0, "snapshot"),
                (1, "text_delta"),
                (0, "snapshot"),
                (1, "text_delta"),
                (2, "text_delta"),
                (3, "done"),
                (3, "run.ended")
            ]
        );
    }
    #[test]
    fn run_checkpoint_preserves_unicode_boundaries_and_host_prompt_details() {
        let mut snapshot = checkpoint(90);
        let prefix = "🙂".repeat(32768);
        snapshot["payload"]["replyText"] = json!(prefix);
        snapshot["payload"]["timeline"] = json!({"version":3,"generationId":"generation_fixture",
            "status":"running","startedAt":1000,"steps":[]});
        snapshot["payload"]["approvals"] = json!([{"approvalId":"approval_fixture",
            "summary":"Review this host-only request","detailsOmitted":true,
            "details":{"kind":"host-only"}}]);
        let (result, _, _) = run_feed(
            vec![
                snapshot.clone(),
                run_frame(
                    91,
                    "run.ended",
                    json!({"runId":"run_fixture","chatId":"chat_fixture","state":"done"}),
                ),
            ],
            false,
            89,
        );
        let events = result.unwrap();
        assert_eq!(events[0].payload, snapshot["payload"]);
    }
    #[test]
    fn run_checkpoint_rejects_malformed_or_foreign_frames_before_publication() {
        let mut invalid_frames = Vec::new();
        for (key, value) in [
            ("runId", json!("run_other")),
            ("chatId", json!("chat_other")),
            ("nextSequence", json!(0)),
            ("nextSequence", json!(92)),
            ("replyText", Value::Null),
            ("replyReasoning", json!("🙂".repeat(32769))),
            ("timeline", Value::Null),
            ("timeline", json!([])),
            ("credentials", json!("private")),
            ("pendingQuestionIds", json!([4])),
        ] {
            let mut frame = checkpoint(90);
            frame["payload"][key] = value;
            invalid_frames.push(frame);
        }
        let mut oversized = checkpoint(90);
        oversized["payload"]["timeline"] = json!({"text":"x".repeat(128*1024)});
        invalid_frames.push(oversized);
        for key in ["runId", "chatId", "reason", "nextSequence"] {
            let mut frame = checkpoint(90);
            frame["payload"].as_object_mut().unwrap().remove(key);
            invalid_frames.push(frame);
        }
        let mut wrong_terminal = checkpoint(90);
        wrong_terminal["terminal"] = json!(true);
        invalid_frames.push(wrong_terminal);
        let mut foreign = checkpoint(90);
        foreign["streamId"] = json!("run_other");
        invalid_frames.push(foreign);
        invalid_frames.push(run_frame(0, "text_delta", json!({"text":"Invalid zero"})));
        for frame in invalid_frames {
            let (result, _, published) = run_feed(vec![frame.clone()], true, 0);
            assert!(result.is_err(), "accepted {frame}");
            assert_eq!(published, 0, "published malformed {frame}");
        }
        let (result, _, published) = run_feed(
            vec![
                run_frame(1, "text_delta", json!({"text":"first"})),
                run_frame(
                    2,
                    "run.ended",
                    json!({"runId":"run_other","chatId":"chat_fixture","state":"done"}),
                ),
            ],
            true,
            0,
        );
        assert!(result.is_err());
        assert_eq!(published, 1, "foreign lifecycle must not publish");
    }
    #[test]
    fn run_checkpoint_named_feed_binds_run_and_chat_across_frames() {
        for field in ["streamId", "chatId"] {
            let mut changed = run_frame(
                91,
                "run.ended",
                json!({"runId":"run_fixture","chatId":"chat_fixture","state":"done"}),
            );
            if field == "streamId" {
                changed[field] = json!("run_other");
            } else {
                changed["payload"][field] = json!("chat_other");
            }
            let (result, _, published) = run_feed(vec![checkpoint(90), changed], false, 89);
            assert!(result.is_err());
            assert_eq!(published, 1, "foreign identity must not publish");
        }
    }
    #[test]
    fn real_pinned_tls_reads_and_sends_once_with_exact_key_and_streams() {
        let f = fixture();
        let client = Client::new(f.connection.clone(), "fixture-bearer-not-real".into()).unwrap();
        let server = thread::spawn(move || {
            for step in 0..3 {
                let (socket, _) = f.listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let tls = rustls::ServerConnection::new(f.config.clone()).unwrap();
                let mut stream = rustls::StreamOwned::new(tls, socket);
                let request = read_request(&mut stream);
                let lower = request.to_ascii_lowercase();
                assert!(lower.contains("authorization: bearer fixture-bearer-not-real"));
                assert!(lower.contains("aiden-protocol-version: 1"));
                match step {
                    0 => {
                        assert!(request.starts_with("GET /api/aiden/v1/workspaces "));
                        respond(
                            &mut stream,
                            "200 OK",
                            "application/json",
                            r#"{"workspaces":[{"id":"workspace_fixture","name":"Test project","permission":"ask","noWorkspace":false}]}"#,
                        );
                    }
                    1 => {
                        assert!(
                            request.starts_with("POST /api/aiden/v1/chats/chat_fixture/turns ")
                        );
                        assert!(lower.contains("idempotency-key: exact-request-identity"));
                        let body: Value =
                            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap())
                                .unwrap();
                        assert_eq!(
                            body,
                            json!({"text":"Hello host","providerId":"provider_fixture","modelId":"model_fixture"})
                        );
                        respond(
                            &mut stream,
                            "202 Accepted",
                            "application/json",
                            r#"{"turnId":"turn_fixture","streamId":"stream_fixture","status":"queued","message":{"id":"message_fixture","role":"user","text":"Hello host"}}"#,
                        );
                    }
                    _ => {
                        assert!(request.starts_with(
                            "GET /api/aiden/v1/streams/stream_fixture/events?after=0 "
                        ));
                        assert!(!lower.contains("aiden-run-checkpoint"));
                        respond(
                            &mut stream,
                            "200 OK",
                            "text/event-stream",
                            "data: {\"protocolVersion\":1,\"streamId\":\"stream_fixture\",\"sequence\":1,\"type\":\"text_delta\",\"terminal\":false,\"payload\":{\"text\":\"Hello back\"}}\n\ndata: {\"protocolVersion\":1,\"streamId\":\"stream_fixture\",\"sequence\":2,\"type\":\"done\",\"terminal\":true,\"payload\":{}}\n\n",
                        );
                    }
                }
            }
        });
        assert_eq!(client.workspaces().unwrap()[0].name, "Test project");
        assert_eq!(
            client
                .start_turn(
                    "chat_fixture",
                    "Hello host",
                    Some("provider_fixture"),
                    Some("model_fixture"),
                    "exact-request-identity"
                )
                .unwrap()
                .stream_id,
            "stream_fixture"
        );
        let mut events = Vec::new();
        client
            .stream_events("stream_fixture", 0, |e| {
                events.push(e);
                true
            })
            .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].payload["text"], "Hello back");
        assert!(events[1].terminal);
        server.join().unwrap();
    }
    #[test]
    fn wrong_spki_prevents_authorization_request_even_with_trusted_certificate() {
        let mut f = fixture();
        f.connection.server_spki_sha256 = format!("sha256/{}", STANDARD.encode([9u8; 32]));
        let client = Client::new(f.connection, "must-not-be-sent".into()).unwrap();
        let server = thread::spawn(move || {
            let (socket, _) = f.listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut stream =
                rustls::StreamOwned::new(rustls::ServerConnection::new(f.config).unwrap(), socket);
            let mut bytes = [0; 1024];
            let result = stream.read(&mut bytes);
            assert!(
                result.is_err() || result.unwrap() == 0,
                "No HTTP credentials may follow a failed pin"
            );
        });
        assert!(client.workspaces().is_err());
        server.join().unwrap();
    }
}

#[cfg(test)]
mod pairing_tests {
    use super::{tests::*, *};

    #[test]
    fn setup_code_authenticates_private_ca_without_transmitting_code() {
        let f = fixture();
        let endpoint = f.connection.endpoint.clone();
        let code = "0123456789ABCDEFGHJK";
        let expiry = (Utc::now() + chrono::Duration::seconds(120))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let payload = json!({"kind":"aiden-pairing-v1","trust":f.connection.trust,"bootstrap":{"protocolVersion":1,"instanceId":"instance_fixture","endpoint":endpoint,"serverSpkiSha256":f.connection.server_spki_sha256,"secret":URL_SAFE_NO_PAD.encode([7u8;32]),"expiresAt":expiry}});
        let session = "pairing_0123456789abcdefghijklmnopqrstuv";
        let salt = [3u8; 16];
        let nonce = [4u8; 12];
        let mut key = [0u8; 32];
        hkdf::Hkdf::<Sha256>::new(Some(&salt), code.as_bytes())
            .expand(
                format!("aiden-manual-pairing-v1\n{session}").as_bytes(),
                &mut key,
            )
            .unwrap();
        let mut ciphertext = Aes256Gcm::new_from_slice(&key)
            .unwrap()
            .encrypt(
                aes_gcm::Nonce::from_slice(&nonce),
                Payload {
                    msg: &serde_json::to_vec(&payload).unwrap(),
                    aad: format!("aiden-manual-pairing-v1\n{session}\n{expiry}").as_bytes(),
                },
            )
            .unwrap();
        let tag = ciphertext.split_off(ciphertext.len() - 16);
        let sealed=json!({"kind":"aiden-manual-pairing-v1","protocolVersion":1,"sessionId":session,"expiresAt":expiry,"salt":URL_SAFE_NO_PAD.encode(salt),"nonce":URL_SAFE_NO_PAD.encode(nonce),"ciphertext":URL_SAFE_NO_PAD.encode(ciphertext),"tag":URL_SAFE_NO_PAD.encode(tag)}).to_string();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (socket, _) = f.listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut stream = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(f.config.clone()).unwrap(),
                    socket,
                );
                let request = read_request(&mut stream);
                assert!(request.starts_with("POST /api/aiden/v1/pairing/manual-bootstrap "));
                assert!(!request.to_ascii_lowercase().contains("authorization"));
                assert!(!request.contains(code));
                assert_eq!(request.split("\r\n\r\n").nth(1), Some("{}"));
                respond(&mut stream, "200 OK", "application/json", &sealed);
            }
        });
        let decrypted = manual_payload(&endpoint, code).unwrap();
        assert_eq!(decrypted.bootstrap.instance_id, "instance_fixture");
        assert_eq!(
            decrypted.bootstrap.server_spki_sha256,
            payload["bootstrap"]["serverSpkiSha256"]
        );
        let wrong = manual_payload(&endpoint, "1123456789ABCDEFGHJK")
            .err()
            .unwrap();
        assert!(wrong.message.contains("did not authenticate"));
        server.join().unwrap();
    }
}

#[cfg(test)]
mod question_tests {
    use super::{tests::*, *};
    use std::{io::ErrorKind, thread};

    fn questions() -> Value {
        json!([
            {"question":"Which report?","header":"Report","multiSelect":false,"options":[
                {"label":"Brief (Recommended)","description":"A short report."},
                {"label":"Full","description":"The whole report."}]},
            {"question":"What should it include?","header":"Include","multiSelect":true,"options":[
                {"label":"Costs","description":"The cost estimate."},
                {"label":"Risks","description":"The risk estimate."}]}
        ])
    }
    fn stream_value() -> Value {
        json!({"question":{"promptId":"q-report","streamId":"s-report","chatId":"chat-report",
            "toolCallId":"call-report","questions":questions(),"expiresAt":"2026-11-06T12:00:00.000Z"}})
    }
    fn run_value() -> Value {
        json!({"promptId":"q-report","toolCallId":"call-report","questions":questions()})
    }
    fn stream() -> StreamQuestion {
        parse_stream_question(stream_value(), "s-report", "chat-report")
            .unwrap()
            .unwrap()
    }
    fn response(value: Value) -> QuestionResponse {
        parse_question_response(value, &stream().questions).unwrap()
    }
    #[test]
    fn question_raw_recommended_identity_and_unicode_display() {
        let pending = stream();
        let option = &pending.questions[0].options[0];
        assert_eq!(option.label, "Brief (Recommended)");
        assert_eq!(option.display_label(), "Brief");
        assert!(option.recommended());
        let answer = response(
            json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"option","answer":"Brief (Recommended)"}]}),
        );
        assert_eq!(
            serde_json::to_value(answer).unwrap(),
            json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"option","answer":"Brief (Recommended)"}]})
        );
        assert!(parse_question_response(json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"option","answer":"Brief"}]}), &pending.questions).is_err());
        let marked = QuestionOption {
            label: "報告\u{feff}(rEcOmMeNdEd)".into(),
            description: "Report".into(),
        };
        assert_eq!(marked.display_label(), "報告");
        assert_eq!(
            QuestionOption {
                label: "(Recommended)".into(),
                description: "Literal".into()
            }
            .display_label(),
            "(Recommended)"
        );
    }
    #[test]
    fn question_single_multi_custom_skips_and_cancel_are_distinct() {
        let answer = response(json!({"cancelled":false,"answers":[
            {"questionIndex":0,"kind":"option","answer":"  Full  "},
            {"questionIndex":1,"kind":"multi","selected":["Risks","Costs"]}]}));
        assert_eq!(
            answer.answers,
            vec![
                QuestionAnswer::Option {
                    question_index: 0,
                    answer: "Full".into()
                },
                QuestionAnswer::Multi {
                    question_index: 1,
                    selected: vec!["Risks".into(), "Costs".into()]
                }
            ]
        );
        let answer = response(
            json!({"cancelled":false,"answers":[{"questionIndex":1,"kind":"custom","answer":"\u{feff}  My own answer\n"}]}),
        );
        assert_eq!(
            answer.answers,
            vec![QuestionAnswer::Custom {
                question_index: 1,
                answer: "My own answer".into()
            }]
        );
        assert!(!response(json!({"cancelled":false,"answers":[]})).cancelled);
        assert!(response(json!({"cancelled":true,"answers":[]})).cancelled);
        // The shared grammar accepts cancellation with otherwise valid answers.
        assert_eq!(response(json!({"cancelled":true,"answers":[{"questionIndex":0,"kind":"custom","answer":"Later"}]})).answers.len(),1);
    }
    #[test]
    fn question_foreign_indices_duplicate_indices_and_wrong_answer_modes_fail() {
        let pending = stream();
        let invalid_answers = [
            json!([{"questionIndex":2,"kind":"custom","answer":"foreign"}]),
            json!([{"questionIndex":-1,"kind":"custom","answer":"foreign"}]),
            json!([{"questionIndex":0.5,"kind":"custom","answer":"foreign"}]),
            json!([{"questionIndex":0,"kind":"custom","answer":"a"},{"questionIndex":0,"kind":"custom","answer":"b"}]),
            json!([{"questionIndex":0,"kind":"option","answer":"Invented"}]),
            json!([{"questionIndex":0,"kind":"multi","selected":["Full"]}]),
            json!([{"questionIndex":1,"kind":"option","answer":"Costs"}]),
            json!([{"questionIndex":1,"kind":"multi","selected":[]}]),
            json!([{"questionIndex":1,"kind":"multi","selected":["Costs","Costs"]}]),
            json!([{"questionIndex":1,"kind":"multi","selected":["Costs","Foreign"]}]),
            json!([{"questionIndex":1,"kind":"multi","selected":[" Costs"]}]),
            json!([{"questionIndex":0,"kind":"custom","answer":" \n "}]),
            json!([{"questionIndex":0,"kind":"custom","answer":"ok","selected":[]}]),
            json!([{"questionIndex":0,"kind":"other","answer":"ok"}]),
        ];
        for answers in invalid_answers {
            assert!(
                parse_question_response(
                    json!({"cancelled":false,"answers":answers}),
                    &pending.questions
                )
                .is_err(),
                "{answers}"
            );
        }
        for value in [
            json!({"answers":[]}),
            json!({"cancelled":"false","answers":[]}),
            json!({"cancelled":false,"answers":[],"timedOut":true}),
            json!({"cancelled":false,"answers":[],"promptId":"q-other"}),
        ] {
            assert!(parse_question_response(value, &pending.questions).is_err());
        }
    }
    #[test]
    fn question_unicode_codepoint_limits_and_ecmascript_whitespace() {
        // Astral characters count as one code point, not bytes or UTF-16 units.
        for (field, maximum) in [
            ("question", 1000),
            ("header", 16),
            ("label", 60),
            ("description", 2000),
        ] {
            let mut value = stream_value();
            let target = if matches!(field, "label" | "description") {
                &mut value["question"]["questions"][0]["options"][0][field]
            } else {
                &mut value["question"]["questions"][0][field]
            };
            *target = json!("🦀".repeat(maximum));
            assert!(
                parse_stream_question(value.clone(), "s-report", "chat-report").is_ok(),
                "{field} at limit"
            );
            let target = if matches!(field, "label" | "description") {
                &mut value["question"]["questions"][0]["options"][0][field]
            } else {
                &mut value["question"]["questions"][0][field]
            };
            *target = json!("🦀".repeat(maximum + 1));
            assert!(
                parse_stream_question(value, "s-report", "chat-report").is_err(),
                "{field} over limit"
            );
        }
        let pending = stream();
        assert!(parse_question_response(json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"custom","answer":"🦀".repeat(4000)}]}), &pending.questions).is_ok());
        assert!(parse_question_response(json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"custom","answer":"🦀".repeat(4001)}]}), &pending.questions).is_err());
        let result = response(
            json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"custom","answer":"\u{0085}ok\u{0085}"}]}),
        );
        assert_eq!(
            result.answers[0],
            QuestionAnswer::Custom {
                question_index: 0,
                answer: "\u{0085}ok\u{0085}".into()
            }
        );
    }
    #[test]
    fn question_cardinality_duplicates_reserved_and_strict_fields() {
        for count in [0, 5] {
            let mut value = stream_value();
            value["question"]["questions"] = json!(vec![questions()[0].clone(); count]);
            assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        }
        let mut four = stream_value();
        four["question"]["questions"] = json!(
            (0..4)
                .map(|i| {
                    let mut q = questions()[0].clone();
                    q["question"] = json!(format!("Question {i}"));
                    q
                })
                .collect::<Vec<_>>()
        );
        assert_eq!(
            parse_stream_question(four, "s-report", "chat-report")
                .unwrap()
                .unwrap()
                .questions
                .len(),
            4
        );
        for count in [1, 6] {
            let mut value = stream_value();
            value["question"]["questions"][0]["options"] = json!(
                (0..count)
                    .map(|i| json!({"label":format!("Option {i}"),"description":"Description"}))
                    .collect::<Vec<_>>()
            );
            assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        }
        let mut five = stream_value();
        five["question"]["questions"][0]["options"] = json!(
            (0..5)
                .map(|i| json!({"label":format!("Option {i}"),"description":"Description"}))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            parse_stream_question(five, "s-report", "chat-report")
                .unwrap()
                .unwrap()
                .questions[0]
                .options
                .len(),
            5
        );
        for label in [
            "Brief",
            "Brief (recommended)",
            "Other (Recommended)",
            "Type something.",
            "Next",
        ] {
            let mut value = stream_value();
            value["question"]["questions"][0]["options"][1]["label"] = json!(label);
            assert!(
                parse_stream_question(value, "s-report", "chat-report").is_err(),
                "{label}"
            );
        }
        let mut duplicate = stream_value();
        duplicate["question"]["questions"][1]["question"] = json!(" Which report? ");
        assert!(parse_stream_question(duplicate, "s-report", "chat-report").is_err());
        for path in [
            vec!["question"],
            vec!["question", "questions"],
            vec!["question", "questions", "options"],
        ] {
            let mut value = stream_value();
            let obj = match path.len() {
                1 => &mut value["question"],
                2 => &mut value["question"]["questions"][0],
                _ => &mut value["question"]["questions"][0]["options"][0],
            };
            obj["unexpected"] = json!(true);
            assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        }
        let mut value = stream_value();
        value["question"]["questions"][0]
            .as_object_mut()
            .unwrap()
            .remove("multiSelect");
        assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
    }
    #[test]
    fn question_stream_and_run_shapes_do_not_invent_run_fields() {
        assert!(
            parse_stream_question(json!({"question":null}), "s-report", "chat-report")
                .unwrap()
                .is_none()
        );
        for value in [
            json!({}),
            json!({"question":null,"extra":true}),
            json!({"question":run_value()}),
        ] {
            assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        }
        assert!(parse_stream_question(stream_value(), "s-other", "chat-report").is_err());
        assert!(parse_stream_question(stream_value(), "s-report", "chat-other").is_err());
        let pending = parse_run_question(run_value(), "run-report").unwrap();
        assert_eq!(pending.run_id, "run-report");
        assert_eq!(pending.question.expires_at, None);
        assert_eq!(
            serde_json::to_value(&pending.question).unwrap(),
            run_value()
        );
        let mut value = run_value();
        value["expiresAt"] = json!("2026-11-06T12:00:00+05:30");
        assert_eq!(
            parse_run_question(value, "run-report")
                .unwrap()
                .question
                .expires_at
                .as_deref(),
            Some("2026-11-06T12:00:00+05:30")
        );
        for field in ["streamId", "chatId", "runId"] {
            let mut value = run_value();
            value[field] = json!("foreign");
            assert!(parse_run_question(value, "run-report").is_err());
        }
        let mut value = run_value();
        value["expiresAt"] = Value::Null;
        assert!(parse_run_question(value, "run-report").is_err());
        assert!(parse_run_question(stream_value()["question"].clone(), "run-report").is_err());
        for field in ["promptId", "streamId", "chatId", "toolCallId", "expiresAt"] {
            let mut value = stream_value();
            value["question"].as_object_mut().unwrap().remove(field);
            assert!(
                parse_stream_question(value, "s-report", "chat-report").is_err(),
                "missing {field}"
            );
        }
    }
    #[test]
    fn question_identity_and_date_validation_rejects_unsafe_routes_and_impossible_instants() {
        for id in ["", "..", "q/foreign", "q?foreign", "q%2fforeign"] {
            let mut value = stream_value();
            value["question"]["promptId"] = json!(id);
            assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        }
        let mut value = stream_value();
        value["question"]["toolCallId"] = json!("a".repeat(129));
        assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        for date in [
            "2026-02-29T12:00:00Z",
            "2026-11-06t12:00:00Z",
            "2026-11-06T12:00:00z",
            "2026-11-06T12:00:60Z",
            "2026-11-06T24:00:00Z",
            "2026-11-06T12:00:00+24:00",
            "2026-11-06T12:00:00.Z",
            "2026-11-06",
            "2026-11-06T12:00:00Z ",
        ] {
            let mut value = stream_value();
            value["question"]["expiresAt"] = json!(date);
            assert!(
                parse_stream_question(value, "s-report", "chat-report").is_err(),
                "{date}"
            );
        }
        let mut value = stream_value();
        value["question"]["expiresAt"] = json!(format!("2026-11-06T12:00:00.{}Z", "1".repeat(50)));
        assert!(parse_stream_question(value, "s-report", "chat-report").is_err());
        // The transport does not manufacture an expiry outcome from the local clock.
        let mut value = stream_value();
        value["question"]["expiresAt"] = json!("2000-02-29T12:00:00.123456789Z");
        assert!(parse_stream_question(value, "s-report", "chat-report").is_ok());
    }
    #[test]
    fn question_malformed_foreign_prompt_and_foreign_answers_never_reach_http() {
        let f = fixture();
        f.listener.set_nonblocking(true).unwrap();
        let client = Client::new(f.connection, "fixture-bearer-not-real".into()).unwrap();
        let pending = stream();
        let good = response(json!({"cancelled":false,"answers":[]}));
        assert!(
            client
                .respond_question(
                    "s-report",
                    "chat-report",
                    "q-other",
                    &pending,
                    &good,
                    "stable-key"
                )
                .is_err()
        );
        assert!(
            client
                .respond_question(
                    "s-other",
                    "chat-report",
                    "q-report",
                    &pending,
                    &good,
                    "stable-key"
                )
                .is_err()
        );
        assert!(
            client
                .respond_question(
                    "s-report",
                    "chat-other",
                    "q-report",
                    &pending,
                    &good,
                    "stable-key"
                )
                .is_err()
        );
        let invalid = QuestionResponse {
            cancelled: false,
            answers: vec![QuestionAnswer::Option {
                question_index: 0,
                answer: "Foreign".into(),
            }],
        };
        assert!(
            client
                .respond_question(
                    "s-report",
                    "chat-report",
                    "q-report",
                    &pending,
                    &invalid,
                    "stable-key"
                )
                .is_err()
        );
        let mut malformed = pending.clone();
        malformed.questions[0].options.clear();
        assert!(
            client
                .respond_question(
                    "s-report",
                    "chat-report",
                    "q-report",
                    &malformed,
                    &good,
                    "stable-key"
                )
                .is_err()
        );
        assert!(
            client
                .respond_question(
                    "s-report",
                    "chat-report",
                    "q-report",
                    &pending,
                    &good,
                    "bad/key"
                )
                .is_err()
        );
        let run = parse_run_question(run_value(), "run-report").unwrap();
        assert!(
            client
                .respond_run_question("run-other", "q-report", &run, &good, "stable-key")
                .is_err()
        );
        assert!(
            client
                .respond_run_question("run-report", "q-other", &run, &good, "stable-key")
                .is_err()
        );
        assert!(
            client
                .respond_run_question("run-report", "q-report", &run, &invalid, "stable-key")
                .is_err()
        );
        assert_eq!(
            f.listener.accept().unwrap_err().kind(),
            ErrorKind::WouldBlock,
            "invalid requests must not open even a TCP connection"
        );
    }
    #[test]
    fn question_receipts_require_exact_prompt_run_and_strict_dates() {
        let valid: QuestionReceipt = parse_question_value(
            json!({"promptId":"q-report","resolvedAt":"2026-11-06T12:00:00Z"}),
        )
        .unwrap();
        validate_question_receipt(&valid, "q-report").unwrap();
        assert!(validate_question_receipt(&valid, "q-other").is_err());
        let mut bad = valid.clone();
        bad.resolved_at = "2026-02-30T00:00:00Z".into();
        assert!(validate_question_receipt(&bad, "q-report").is_err());
        assert!(
            parse_question_value::<QuestionReceipt>(
                json!({"promptId":"q-report","resolvedAt":"2026-11-06T12:00:00Z","extra":true})
            )
            .is_err()
        );
        let valid:RunQuestionReceipt=parse_question_value(json!({"runId":"run-report","promptId":"q-report","outcome":"answered","resolvedAt":"2026-11-06T12:00:00Z"})).unwrap();
        validate_run_question_receipt(&valid, "run-report", "q-report").unwrap();
        assert!(validate_run_question_receipt(&valid, "run-other", "q-report").is_err());
        assert!(validate_run_question_receipt(&valid, "run-report", "q-other").is_err());
        let mut expired = valid.clone();
        expired.outcome = "expired".into();
        validate_run_question_receipt(&expired, "run-report", "q-report").unwrap();
        for outcome in ["cancelled", "dismissed", "unknown"] {
            let mut bad = valid.clone();
            bad.outcome = outcome.into();
            assert!(validate_run_question_receipt(&bad, "run-report", "q-report").is_err());
        }
    }
    #[test]
    fn question_pinned_https_uses_existing_routes_body_and_stable_keys_once() {
        let f = fixture();
        let client = Client::new(f.connection, "fixture-bearer-not-real".into()).unwrap();
        let (finished, response_received) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            for step in 0..5 {
                let (socket, _) = f.listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut tls = rustls::StreamOwned::new(
                    rustls::ServerConnection::new(f.config.clone()).unwrap(),
                    socket,
                );
                let request = read_request(&mut tls);
                let lower = request.to_ascii_lowercase();
                assert!(lower.contains("authorization: bearer fixture-bearer-not-real"));
                match step {
                    0 => {
                        assert!(
                            request.starts_with("GET /api/aiden/v1/streams/s-report/question ")
                        );
                        respond(
                            &mut tls,
                            "200 OK",
                            "application/json",
                            &stream_value().to_string(),
                        );
                    }
                    1 => {
                        assert!(
                            request.starts_with("POST /api/aiden/v1/questions/q-report/respond ")
                        );
                        assert!(lower.contains("idempotency-key: stable-stream-key"));
                        let body: Value =
                            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap())
                                .unwrap();
                        assert_eq!(
                            body,
                            json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"option","answer":"Brief (Recommended)"},{"questionIndex":1,"kind":"multi","selected":["Costs","Risks"]}]})
                        );
                        respond(
                            &mut tls,
                            "200 OK",
                            "application/json",
                            r#"{"promptId":"q-report","resolvedAt":"2026-11-06T12:00:00Z"}"#,
                        );
                    }
                    2 => {
                        assert!(request.starts_with(
                            "POST /api/aiden/v1/runs/run-report/questions/q-report/respond "
                        ));
                        assert!(lower.contains("idempotency-key: stable-run-key"));
                        let body: Value =
                            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap())
                                .unwrap();
                        assert_eq!(body, json!({"cancelled":true,"answers":[]}));
                        respond(
                            &mut tls,
                            "200 OK",
                            "application/json",
                            r#"{"runId":"run-report","promptId":"q-report","outcome":"answered","resolvedAt":"2026-11-06T12:00:00Z"}"#,
                        );
                    }
                    3 => {
                        assert!(
                            request.starts_with("POST /api/aiden/v1/questions/q-report/respond ")
                        );
                        assert!(lower.contains("idempotency-key: mismatched-receipt-key"));
                        respond(
                            &mut tls,
                            "200 OK",
                            "application/json",
                            r#"{"promptId":"q-other","resolvedAt":"2026-11-06T12:00:00Z"}"#,
                        );
                    }
                    _ => {
                        assert!(
                            request.starts_with("POST /api/aiden/v1/questions/q-report/respond ")
                        );
                        assert!(lower.contains("idempotency-key: uncertain-original-key"));
                        let body: Value =
                            serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap())
                                .unwrap();
                        assert_eq!(body, json!({"cancelled":true,"answers":[]}));
                        // The host consumed the write, but no acknowledgement reaches the caller.
                        drop(tls);
                        response_received
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap();
                    }
                }
            }
            f.listener.set_nonblocking(true).unwrap();
            assert_eq!(
                f.listener.accept().unwrap_err().kind(),
                ErrorKind::WouldBlock,
                "no automatic write retry"
            );
        });
        let pending = client
            .stream_question("s-report", "chat-report")
            .unwrap()
            .unwrap();
        let answer = response(
            json!({"cancelled":false,"answers":[{"questionIndex":0,"kind":"option","answer":"Brief (Recommended)"},{"questionIndex":1,"kind":"multi","selected":["Costs","Risks"]}]}),
        );
        assert_eq!(
            client
                .respond_question(
                    "s-report",
                    "chat-report",
                    "q-report",
                    &pending,
                    &answer,
                    "stable-stream-key"
                )
                .unwrap()
                .prompt_id,
            "q-report"
        );
        let run = parse_run_question(run_value(), "run-report").unwrap();
        let cancel = response(json!({"cancelled":true,"answers":[]}));
        assert_eq!(
            client
                .respond_run_question("run-report", "q-report", &run, &cancel, "stable-run-key")
                .unwrap()
                .outcome,
            "answered"
        );
        assert!(
            client
                .respond_question(
                    "s-report",
                    "chat-report",
                    "q-report",
                    &pending,
                    &answer,
                    "mismatched-receipt-key"
                )
                .is_err()
        );
        let uncertain = client
            .respond_question(
                "s-report",
                "chat-report",
                "q-report",
                &pending,
                &cancel,
                "uncertain-original-key",
            )
            .unwrap_err();
        assert_eq!(uncertain.status, None);
        assert_eq!(uncertain.code, "invalid_response");
        finished.send(()).unwrap();
        server.join().unwrap();
    }
}

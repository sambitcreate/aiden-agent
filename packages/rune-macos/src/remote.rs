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
}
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
        self.events_cancellable(&format!("/streams/{id}/events"), after, cancel, |value| {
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
        })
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
            after,
            cancel,
            callback,
        )
    }
    fn read_run(
        &self,
        path: &str,
        id: Option<&str>,
        after: u64,
        cancel: &AtomicBool,
        mut callback: impl FnMut(RunEvent) -> bool,
    ) -> Result<()> {
        let mut identity = id.map(str::to_owned);
        let mut sequence = after;
        self.events_cancellable(path, after, cancel, |value| {
            let e: RunEvent =
                serde_json::from_value(value).map_err(|_| invalid("Invalid run event."))?;
            if e.protocol_version != 1
                || e.sequence == 0
                || identity.as_ref().is_some_and(|s| s != &e.run_id)
            {
                return Err(invalid("Run identity changed."));
            }
            identity.get_or_insert(e.run_id.clone());
            if e.sequence < sequence || (e.sequence == sequence && e.type_ != "run.ended") {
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
        callback: impl FnMut(Value) -> Result<bool>,
    ) -> Result<()> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let response = self
            .request(Method::GET, path)
            .query(&[("after", after)])
            .header("Accept", "text/event-stream")
            .header("Last-Event-ID", after.to_string())
            .send()
            .map_err(network)?;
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

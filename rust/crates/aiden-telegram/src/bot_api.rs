//! Telegram Bot API client — long-polling transport, message delivery, and bot identity.
//! Port of `main/services/telegram/telegram-bot-api.ts`.

use std::collections::BTreeMap;
use std::future::Future;
use std::io::Read;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

/// Default Telegram Bot API base URL.
pub const TELEGRAM_API_BASE_URL: &str = "https://api.telegram.org";

/// Grace beyond the server-side long-poll window before the client gives up.
pub const TELEGRAM_LONG_POLL_GRACE_MS: u64 = 10_000;
const TELEGRAM_REQUEST_TIMEOUT_MS: u64 = 30_000;
const TELEGRAM_COMMAND_MENU_TIMEOUT_MS: u64 = 10_000;
const TELEGRAM_TRANSFER_BASE_MS: u64 = 30_000;
const TELEGRAM_TRANSFER_BYTES_PER_SECOND: f64 = (128 * 1024) as f64;
const TELEGRAM_TRANSFER_MAX_MS: u64 = 10 * 60_000;
const TELEGRAM_UNKNOWN_TRANSFER_BYTES: f64 = (20 * 1024 * 1024) as f64;

/// Maximum Telegram Bot API file download size (20 MiB).
pub const MAX_TELEGRAM_API_DOWNLOAD_BYTES: usize = 20 * 1024 * 1024;

/// Telegram User object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramUser {
    pub id: i64,
    #[serde(default)]
    pub is_bot: bool,
    #[serde(default)]
    pub first_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_topics_enabled: Option<bool>,
}

/// Telegram Chat object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramChat {
    pub id: i64,
    #[serde(rename = "type")]
    pub chat_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_name: Option<String>,
}

/// Telegram PhotoSize object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramPhotoSize {
    pub file_id: String,
    #[serde(default)]
    pub file_unique_id: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
}

/// Telegram Document object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramDocument {
    pub file_id: String,
    #[serde(default)]
    pub file_unique_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
}

/// Telegram Voice object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramVoice {
    pub file_id: String,
    #[serde(default)]
    pub file_unique_id: String,
    #[serde(default)]
    pub duration: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
}

/// Telegram Audio object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramAudio {
    pub file_id: String,
    #[serde(default)]
    pub file_unique_id: String,
    #[serde(default)]
    pub duration: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub performer: Option<String>,
}

/// Telegram Video object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramVideo {
    pub file_id: String,
    #[serde(default)]
    pub file_unique_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub duration: u32,
}

/// Telegram File descriptor returned by `getFile`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramFile {
    pub file_id: String,
    #[serde(default)]
    pub file_unique_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_size: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_path: Option<String>,
}

/// Telegram BotCommand entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramBotCommand {
    pub command: String,
    pub description: String,
}

/// Inline keyboard button style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TelegramButtonStyle {
    Primary,
    Success,
    Danger,
}

/// Inline keyboard button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramInlineKeyboardButton {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_data: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<TelegramButtonStyle>,
}

/// Inline keyboard markup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramInlineKeyboardMarkup {
    pub inline_keyboard: Vec<Vec<TelegramInlineKeyboardButton>>,
}

/// Forum topic descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramForumTopic {
    pub message_thread_id: i64,
    #[serde(default)]
    pub name: String,
}

/// Message entity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramMessageEntity {
    #[serde(rename = "type")]
    pub entity_type: String,
    pub offset: usize,
    pub length: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Emoji reaction entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramReactionTypeEmoji {
    #[serde(rename = "type")]
    pub reaction_type: String,
    /// Empty for the non-emoji reaction types (`custom_emoji`, `paid`).
    #[serde(default)]
    pub emoji: String,
}

/// Reaction update event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramMessageReactionUpdated {
    pub chat: TelegramChat,
    pub message_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<TelegramUser>,
    #[serde(default)]
    pub old_reaction: Vec<TelegramReactionTypeEmoji>,
    #[serde(default)]
    pub new_reaction: Vec<TelegramReactionTypeEmoji>,
    /// Not part of Telegram's documented payload; honored when it is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_thread_id: Option<i64>,
    #[serde(default)]
    pub date: i64,
}

/// Telegram Message object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelegramMessage {
    pub message_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<TelegramUser>,
    pub chat: TelegramChat,
    #[serde(default)]
    pub date: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entities: Option<Vec<TelegramMessageEntity>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to_message: Option<Box<TelegramMessage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_group_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_thread_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo: Option<Vec<TelegramPhotoSize>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<TelegramDocument>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<TelegramVoice>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<TelegramAudio>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<TelegramVideo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animation: Option<TelegramDocument>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forward_origin: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_markup: Option<TelegramInlineKeyboardMarkup>,
}

/// Telegram CallbackQuery object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelegramCallbackQuery {
    pub id: String,
    pub from: TelegramUser,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<TelegramMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

/// Telegram Update object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelegramUpdate {
    pub update_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<TelegramMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_message: Option<TelegramMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_query: Option<TelegramCallbackQuery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_reaction: Option<TelegramMessageReactionUpdated>,
}

/// Optional parameters inside a failed Telegram API response.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramResponseParameters {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<u64>,
}

/// Raw Telegram Bot API JSON envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TelegramApiResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<TelegramResponseParameters>,
}

/// Retryable or transport error from the Telegram Bot API.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
#[error("{message}")]
pub struct TelegramApiError {
    pub message: String,
    pub code: u16,
    pub retry_after: Option<u64>,
}

impl TelegramApiError {
    pub fn new(message: impl Into<String>, code: u16, retry_after: Option<u64>) -> Self {
        Self { message: redact_bot_tokens(&message.into()), code, retry_after }
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self::new(message, 0, None)
    }

    pub fn aborted() -> Self {
        Self::new("Telegram polling aborted.", 0, None)
    }

    pub fn timed_out() -> Self {
        Self::new("The Telegram request timed out.", 0, None)
    }

    /// Blank out the bot token wherever a lower layer put it.
    fn without_secret(mut self, token: &str) -> Self {
        for secret in [token, escape_token(token).as_str()] {
            if !secret.is_empty() {
                self.message = self.message.replace(secret, "[REDACTED]");
            }
        }
        self
    }
}

/// Redact any `/bot<token>` segment from URLs or error text so tokens never leak.
pub fn redact_bot_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("/bot") {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + 4..];
        let end = after.find(['/', '?', '#', ' ', '\n', '\r', '\t', '"', '\'']).unwrap_or(after.len());
        if end > 0 {
            out.push_str("/bot[REDACTED]");
            rest = &after[end..];
        } else {
            out.push_str("/bot");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Client-side deadline for one JSON Bot API request.
pub fn telegram_request_timeout_ms(method: &str, body: &Map<String, Value>) -> u64 {
    if method == "getUpdates" {
        let seconds = body.get("timeout").and_then(Value::as_f64).filter(|&s| s.is_finite() && s > 0.0).unwrap_or(0.0);
        return (seconds * 1000.0) as u64 + TELEGRAM_LONG_POLL_GRACE_MS;
    }
    if method == "setMyCommands" {
        return TELEGRAM_COMMAND_MENU_TIMEOUT_MS;
    }
    TELEGRAM_REQUEST_TIMEOUT_MS
}

/// Client-side deadline for a file transfer, scaled by its size.
pub fn telegram_transfer_timeout_ms(size_bytes: Option<f64>) -> u64 {
    let bytes = size_bytes.filter(|&b| b.is_finite() && b >= 0.0).unwrap_or(TELEGRAM_UNKNOWN_TRANSFER_BYTES);
    let transfer_ms = ((bytes / TELEGRAM_TRANSFER_BYTES_PER_SECOND) * 1000.0).ceil() as u64;
    TELEGRAM_TRANSFER_MAX_MS.min(TELEGRAM_TRANSFER_BASE_MS.saturating_add(transfer_ms))
}

/// Per-request cancellation & metadata options.
#[derive(Clone, Default)]
pub struct TelegramRequestOptions {
    pub cancel: Option<CancellationToken>,
    pub size_bytes: Option<u64>,
}

/// Multipart file payload for `sendDocument` / `sendVoice`.
#[derive(Debug, Clone)]
pub struct TelegramUploadFile {
    pub field: String,
    pub bytes: Vec<u8>,
    pub name: String,
    pub mime_type: String,
}

/// Pluggable JSON transport for Telegram Bot API calls.
#[async_trait]
pub trait TelegramTransport: Send + Sync {
    async fn call(
        &self,
        method: &str,
        body: Map<String, Value>,
        options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError>;
}

/// Pluggable file download transport.
#[async_trait]
pub trait TelegramFileDownloader: Send + Sync {
    async fn download(&self, file_path: &str, options: TelegramRequestOptions) -> Result<Vec<u8>, TelegramApiError>;
}

/// Pluggable multipart upload transport.
#[async_trait]
pub trait TelegramUploadTransport: Send + Sync {
    async fn upload(
        &self,
        method: &str,
        fields: BTreeMap<String, String>,
        file: TelegramUploadFile,
        options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError>;
}

/// Async token resolver closure type.
pub type TokenResolver = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

/// Helper to construct a [`TokenResolver`] from an async closure.
pub fn token_resolver<F, Fut>(f: F) -> TokenResolver
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Option<String>> + Send + 'static,
{
    Arc::new(move || Box::pin(f()))
}

/// Waits out a request deadline of the given milliseconds (`AbortSignal.timeout` in the TypeScript
/// transport); tests hand in deadlines they can fire themselves.
pub type TelegramDeadline = Arc<dyn Fn(u64) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// How long a TCP/TLS connection or name lookup may take, and how long an open connection may stay
/// silent. These end the blocking thread by itself; the request's own deadline is enforced outside.
const TELEGRAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// [`TelegramDeadline`] on the system timer.
pub fn system_deadline() -> TelegramDeadline {
    Arc::new(|ms| Box::pin(tokio::time::sleep(Duration::from_millis(ms))))
}

/// What the three production transports share: the fixed host, the token and the deadlines.
struct TelegramHttp {
    resolver: TokenResolver,
    base_url: String,
    deadline: TelegramDeadline,
}

/// Closes a request's sockets once its caller is gone, so a stopped poller keeps nothing open.
struct CloseOnDrop(Option<ureq::Agent>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        if let Some(agent) = self.0.take() {
            agent.shutdown();
        }
    }
}

impl TelegramHttp {
    fn new(resolver: TokenResolver) -> Self {
        Self { resolver, base_url: TELEGRAM_API_BASE_URL.to_owned(), deadline: system_deadline() }
    }

    fn set_base_url(&mut self, base_url: impl Into<String>) {
        self.base_url = base_url.into().trim_end_matches('/').to_owned();
    }

    async fn token(&self) -> Result<String, TelegramApiError> {
        (self.resolver)()
            .await
            .filter(|token| !token.is_empty())
            .ok_or_else(|| TelegramApiError::transport("No Telegram bot token configured."))
    }

    /// Run one blocking request under its deadline and the caller's cancel token. Redirects are never
    /// followed: the URL carries the bot token and Telegram never answers with one.
    async fn run<T, F>(
        &self,
        token: String,
        timeout_ms: u64,
        cancel: Option<CancellationToken>,
        work: F,
    ) -> Result<T, TelegramApiError>
    where
        T: Send + 'static,
        F: FnOnce(&ureq::Agent) -> Result<T, TelegramApiError> + Send + 'static,
    {
        let silence = Duration::from_millis(timeout_ms).max(TELEGRAM_CONNECT_TIMEOUT);
        let config = aiden_net_trust::agent_config_for(&self.base_url)
            .https_only(self.base_url.starts_with("https://"))
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_resolve(Some(TELEGRAM_CONNECT_TIMEOUT))
            .timeout_connect(Some(TELEGRAM_CONNECT_TIMEOUT))
            .timeout_recv_response(Some(silence))
            // Never `timeout_global` or `timeout_recv_body`: a slow but live transfer is bounded by
            // its own size-scaled deadline below.
            .timeout_per_read(Some(silence))
            .timeout_per_write(Some(silence))
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let deadline = (self.deadline)(timeout_ms);
        let _close = CloseOnDrop(Some(agent.clone()));
        let task = tokio::task::spawn_blocking(move || work(&agent));
        let cancelled = async {
            match cancel {
                Some(cancel) => cancel.cancelled_owned().await,
                None => std::future::pending().await,
            }
        };
        let result = tokio::select! {
            biased;
            () = cancelled => Err(TelegramApiError::aborted()),
            () = deadline => Err(TelegramApiError::timed_out()),
            joined = task => joined.unwrap_or_else(|_| Err(TelegramApiError::transport("Telegram API request failed."))),
        };
        result.map_err(|error| error.without_secret(&token))
    }
}

/// Bot tokens are `digits:[A-Za-z0-9_-]`. Anything else is escaped, so a mistyped token can only be
/// refused by Telegram and never rewrites the request path.
fn escape_path_segment(segment: &str, keep: &[u8]) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || keep.contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn escape_token(token: &str) -> String {
    escape_path_segment(token, b":_-")
}

/// `file_path` from `getFile`, as a path below `/file/bot<token>/` and nowhere else.
fn escape_file_path(file_path: &str) -> Result<String, TelegramApiError> {
    let segments: Vec<&str> = file_path.split('/').collect();
    if segments.iter().any(|segment| matches!(*segment, "" | "." | "..") || segment.contains('\\')) {
        return Err(TelegramApiError::transport("Telegram returned an unsafe file path."));
    }
    Ok(segments.iter().map(|segment| escape_path_segment(segment, b"-_.~")).collect::<Vec<_>>().join("/"))
}

fn refuse_redirect(status: u16) -> Result<(), TelegramApiError> {
    if (300..400).contains(&status) {
        return Err(TelegramApiError::new(format!("Telegram API redirected unexpectedly ({status})."), status, None));
    }
    Ok(())
}

fn read_envelope(mut response: ureq::http::Response<ureq::Body>) -> Result<TelegramApiResponse, TelegramApiError> {
    refuse_redirect(response.status().as_u16())?;
    let text = response.body_mut().read_to_string().map_err(|e| TelegramApiError::transport(e.to_string()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| TelegramApiError::transport(format!("Invalid Telegram JSON: {e}")))?;
    Ok(TelegramApiResponse::from_json(value))
}

impl TelegramApiResponse {
    /// Read the envelope field by field, so an unexpected type never hides a delivered result.
    fn from_json(mut value: Value) -> Self {
        let retry_after = value
            .pointer("/parameters/retry_after")
            .and_then(Value::as_f64)
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .map(|seconds| seconds.ceil() as u64);
        Self {
            ok: value.get("ok").and_then(Value::as_bool).unwrap_or(false),
            description: value.get("description").and_then(Value::as_str).map(str::to_owned),
            error_code: value.get("error_code").and_then(Value::as_u64).and_then(|code| u16::try_from(code).ok()),
            parameters: retry_after.map(|seconds| TelegramResponseParameters { retry_after: Some(seconds) }),
            result: value.get_mut("result").map(Value::take),
        }
    }
}

/// Production HTTP JSON transport (defaults to `https://api.telegram.org`, overridable for loopback tests).
pub struct HttpTelegramTransport {
    http: TelegramHttp,
}

impl HttpTelegramTransport {
    pub fn new(resolver: TokenResolver) -> Self {
        Self { http: TelegramHttp::new(resolver) }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.http.set_base_url(base_url);
        self
    }

    pub fn with_deadline(mut self, deadline: TelegramDeadline) -> Self {
        self.http.deadline = deadline;
        self
    }
}

#[async_trait]
impl TelegramTransport for HttpTelegramTransport {
    async fn call(
        &self,
        method: &str,
        body: Map<String, Value>,
        options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        let token = self.http.token().await?;
        let timeout_ms = telegram_request_timeout_ms(method, &body);
        let url = format!("{}/bot{}/{method}", self.http.base_url, escape_token(&token));
        let payload =
            serde_json::to_string(&Value::Object(body)).map_err(|e| TelegramApiError::transport(e.to_string()))?;
        self.http
            .run(token, timeout_ms, options.cancel, move |agent| {
                let response = agent
                    .post(&url)
                    .header("Content-Type", "application/json")
                    .send(payload.as_bytes())
                    .map_err(|e| TelegramApiError::transport(e.to_string()))?;
                read_envelope(response)
            })
            .await
    }
}

/// Production HTTP file downloader with a strict 20 MiB ceiling.
pub struct HttpTelegramFileDownloader {
    http: TelegramHttp,
    max_bytes: usize,
}

impl HttpTelegramFileDownloader {
    pub fn new(resolver: TokenResolver) -> Self {
        Self { http: TelegramHttp::new(resolver), max_bytes: MAX_TELEGRAM_API_DOWNLOAD_BYTES }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.http.set_base_url(base_url);
        self
    }

    pub fn with_deadline(mut self, deadline: TelegramDeadline) -> Self {
        self.http.deadline = deadline;
        self
    }

    pub fn with_max_bytes(mut self, max_bytes: usize) -> Self {
        self.max_bytes = max_bytes;
        self
    }
}

#[async_trait]
impl TelegramFileDownloader for HttpTelegramFileDownloader {
    async fn download(&self, file_path: &str, options: TelegramRequestOptions) -> Result<Vec<u8>, TelegramApiError> {
        let token = self.http.token().await?;
        let timeout_ms = telegram_transfer_timeout_ms(options.size_bytes.map(|b| b as f64));
        let url = format!("{}/file/bot{}/{}", self.http.base_url, escape_token(&token), escape_file_path(file_path)?);
        let max_bytes = self.max_bytes;
        self.http
            .run(token, timeout_ms, options.cancel, move |agent| {
                let mut response = agent.get(&url).call().map_err(|e| TelegramApiError::transport(e.to_string()))?;
                let status = response.status();
                if !status.is_success() {
                    let reason = status.canonical_reason().unwrap_or("");
                    return Err(TelegramApiError::new(
                        format!("Telegram file download failed: {} {reason}", status.as_u16()),
                        status.as_u16(),
                        None,
                    ));
                }
                let mut bytes = Vec::new();
                response
                    .body_mut()
                    .as_reader()
                    .take((max_bytes as u64).saturating_add(1))
                    .read_to_end(&mut bytes)
                    .map_err(|e| TelegramApiError::transport(e.to_string()))?;
                if bytes.len() > max_bytes {
                    return Err(TelegramApiError::transport(format!(
                        "Telegram file download exceeded {max_bytes} byte limit."
                    )));
                }
                Ok(bytes)
            })
            .await
    }
}

/// Production HTTP multipart upload transport.
pub struct HttpTelegramUploadTransport {
    http: TelegramHttp,
}

impl HttpTelegramUploadTransport {
    pub fn new(resolver: TokenResolver) -> Self {
        Self { http: TelegramHttp::new(resolver) }
    }

    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.http.set_base_url(base_url);
        self
    }

    pub fn with_deadline(mut self, deadline: TelegramDeadline) -> Self {
        self.http.deadline = deadline;
        self
    }
}

/// Escape a form-data name or file name the way `FormData` does.
fn escape_form_name(name: &str) -> String {
    name.replace('\r', "%0D").replace('\n', "%0A").replace('"', "%22")
}

fn encode_multipart(boundary: &str, fields: &BTreeMap<String, String>, file: &TelegramUploadFile) -> Vec<u8> {
    let mut body = Vec::with_capacity(file.bytes.len() + 1024);
    for (name, value) in fields {
        let name = escape_form_name(name);
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes(),
        );
    }
    let mime_type = if file.mime_type.is_empty() || !file.mime_type.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        "application/octet-stream"
    } else {
        &file.mime_type
    };
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {mime_type}\r\n\r\n",
            escape_form_name(&file.field),
            escape_form_name(&file.name),
        )
        .as_bytes(),
    );
    body.extend_from_slice(&file.bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[async_trait]
impl TelegramUploadTransport for HttpTelegramUploadTransport {
    async fn upload(
        &self,
        method: &str,
        fields: BTreeMap<String, String>,
        file: TelegramUploadFile,
        options: TelegramRequestOptions,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        let token = self.http.token().await?;
        let timeout_ms = telegram_transfer_timeout_ms(Some(file.bytes.len() as f64));
        let url = format!("{}/bot{}/{method}", self.http.base_url, escape_token(&token));
        let boundary = format!("----AidenTelegramBoundary{}", uuid::Uuid::new_v4().simple());
        let body = encode_multipart(&boundary, &fields, &file);
        let content_type = format!("multipart/form-data; boundary={boundary}");
        self.http
            .run(token, timeout_ms, options.cancel, move |agent| {
                let response = agent
                    .post(&url)
                    .header("Content-Type", &content_type)
                    .send(body.as_slice())
                    .map_err(|e| TelegramApiError::transport(e.to_string()))?;
                read_envelope(response)
            })
            .await
    }
}

/// The result of a call that Telegram accepted.
fn unwrap_result(res: TelegramApiResponse) -> Result<Value, TelegramApiError> {
    if !res.ok {
        let retry = res.parameters.and_then(|p| p.retry_after);
        let msg = res.description.unwrap_or_else(|| "Telegram API request failed.".to_owned());
        return Err(TelegramApiError::new(msg, res.error_code.unwrap_or(0), retry));
    }
    Ok(res.result.unwrap_or(Value::Null))
}

fn unwrap_response<T: serde::de::DeserializeOwned>(res: TelegramApiResponse) -> Result<T, TelegramApiError> {
    read_object(unwrap_result(res)?).ok_or_else(|| TelegramApiError::transport("Unexpected Telegram API result."))
}

/// Read a Telegram object, leaving out the optional fields this build cannot read. Telegram adds and
/// widens fields at any time, and one of them must not make a delivered message look undelivered.
fn read_object<T: serde::de::DeserializeOwned>(value: Value) -> Option<T> {
    if let Ok(parsed) = T::deserialize(&value) {
        return Some(parsed);
    }
    let Value::Object(fields) = value else {
        return None;
    };
    let (mut kept, optional): (Map<String, Value>, Map<String, Value>) =
        fields.into_iter().partition(|(name, _)| REQUIRED_FIELDS.contains(&name.as_str()));
    T::deserialize(Value::Object(kept.clone())).ok()?;
    for (name, field) in optional {
        kept.insert(name.clone(), field);
        if T::deserialize(Value::Object(kept.clone())).is_err() {
            kept.remove(&name);
        }
    }
    T::deserialize(Value::Object(kept)).ok()
}

/// Fields without which one of the objects above means nothing.
const REQUIRED_FIELDS: [&str; 7] = ["id", "type", "message_id", "chat", "file_id", "message_thread_id", "from"];

/// `getUpdates` results, one by one: an update this build cannot read keeps its id (so polling moves
/// past it) and loses only the part that is unreadable.
fn read_updates(result: Value) -> Result<Vec<TelegramUpdate>, TelegramApiError> {
    let Value::Array(updates) = result else {
        return Err(TelegramApiError::transport("Unexpected Telegram API result."));
    };
    Ok(updates
        .into_iter()
        .filter_map(|mut update| {
            let update_id = update.get("update_id").and_then(Value::as_i64)?;
            let mut take = |name: &str| update.get_mut(name).map(Value::take).filter(|value| !value.is_null());
            Some(TelegramUpdate {
                update_id,
                message: take("message").and_then(read_object),
                edited_message: take("edited_message").and_then(read_object),
                callback_query: take("callback_query").and_then(read_object),
                message_reaction: take("message_reaction").and_then(read_object),
            })
        })
        .collect())
}

/// Parameters for `sendMessage`.
#[derive(Debug, Clone, Default)]
pub struct SendMessageParams {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub text: String,
    pub parse_mode: Option<String>,
    pub reply_markup: Option<Value>,
    pub disable_preview: bool,
}

/// Parameters for `editMessageText`.
#[derive(Debug, Clone)]
pub struct EditMessageTextParams {
    pub chat_id: i64,
    pub message_id: i64,
    pub text: String,
    pub parse_mode: Option<String>,
    pub reply_markup: Option<Value>,
    pub disable_preview: bool,
}

/// Parameters for `sendRichMessage`.
#[derive(Debug, Clone)]
pub struct SendRichMessageParams {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub markdown: String,
    pub reply_markup: Option<Value>,
}

/// Parameters for `sendRichMessageDraft`.
#[derive(Debug, Clone)]
pub struct SendRichMessageDraftParams {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub draft_id: i64,
    pub markdown: String,
}

/// Parameters for `sendDocument`.
#[derive(Debug, Clone)]
pub struct SendDocumentParams {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub bytes: Vec<u8>,
    pub name: String,
    pub mime_type: Option<String>,
    pub caption: Option<String>,
}

/// Parameters for `sendVoice`.
#[derive(Debug, Clone)]
pub struct SendVoiceParams {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub bytes: Vec<u8>,
    pub name: Option<String>,
    pub mime_type: Option<String>,
    pub caption: Option<String>,
}

/// Telegram Bot API client.
#[derive(Clone)]
pub struct TelegramBotApi {
    transport: Arc<dyn TelegramTransport>,
    file_downloader: Option<Arc<dyn TelegramFileDownloader>>,
    upload_transport: Option<Arc<dyn TelegramUploadTransport>>,
}

impl TelegramBotApi {
    pub fn new(
        transport: Arc<dyn TelegramTransport>,
        file_downloader: Option<Arc<dyn TelegramFileDownloader>>,
        upload_transport: Option<Arc<dyn TelegramUploadTransport>>,
    ) -> Self {
        Self { transport, file_downloader, upload_transport }
    }

    async fn call_with_abort(
        &self,
        method: &str,
        body: Map<String, Value>,
        cancel: Option<CancellationToken>,
    ) -> Result<TelegramApiResponse, TelegramApiError> {
        if let Some(ref token) = cancel {
            if token.is_cancelled() {
                return Err(TelegramApiError::aborted());
            }
            let opts = TelegramRequestOptions { cancel: Some(token.clone()), size_bytes: None };
            tokio::select! {
                biased;
                () = token.cancelled() => Err(TelegramApiError::aborted()),
                res = self.transport.call(method, body, opts) => res,
            }
        } else {
            self.transport.call(method, body, TelegramRequestOptions::default()).await
        }
    }

    pub async fn get_updates(
        &self,
        offset: Option<i64>,
        timeout_seconds: u64,
        cancel: Option<CancellationToken>,
    ) -> Result<Vec<TelegramUpdate>, TelegramApiError> {
        let mut body = Map::new();
        body.insert("timeout".into(), json!(timeout_seconds));
        body.insert(
            "allowed_updates".into(),
            json!(["message", "edited_message", "callback_query", "message_reaction"]),
        );
        if let Some(off) = offset {
            body.insert("offset".into(), json!(off));
        }
        let res = self.call_with_abort("getUpdates", body, cancel).await?;
        read_updates(unwrap_result(res)?)
    }

    pub async fn get_me(&self, cancel: Option<CancellationToken>) -> Result<TelegramUser, TelegramApiError> {
        let res = self.call_with_abort("getMe", Map::new(), cancel).await?;
        unwrap_response(res)
    }

    pub async fn create_forum_topic(&self, chat_id: i64, name: &str) -> Result<TelegramForumTopic, TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(chat_id));
        body.insert("name".into(), json!(name));
        let res = self.call_with_abort("createForumTopic", body, None).await?;
        unwrap_response(res)
    }

    pub async fn delete_forum_topic(&self, chat_id: i64, thread_id: i64) -> Result<(), TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(chat_id));
        body.insert("message_thread_id".into(), json!(thread_id));
        let res = self.call_with_abort("deleteForumTopic", body, None).await?;
        unwrap_result(res)?;
        Ok(())
    }

    pub async fn get_file(&self, file_id: &str) -> Result<TelegramFile, TelegramApiError> {
        let mut body = Map::new();
        body.insert("file_id".into(), json!(file_id));
        let res = self.call_with_abort("getFile", body, None).await?;
        unwrap_response(res)
    }

    pub async fn download_file(&self, file_id: &str) -> Result<(TelegramFile, Vec<u8>), TelegramApiError> {
        let downloader = self
            .file_downloader
            .as_ref()
            .ok_or_else(|| TelegramApiError::transport("Telegram file downloads are unavailable."))?;
        let file = self.get_file(file_id).await?;
        let path = file
            .file_path
            .as_deref()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| TelegramApiError::transport("Telegram did not return a file path."))?;
        let bytes =
            downloader.download(path, TelegramRequestOptions { cancel: None, size_bytes: file.file_size }).await?;
        Ok((file, bytes))
    }

    pub async fn send_document(&self, params: SendDocumentParams) -> Result<TelegramMessage, TelegramApiError> {
        let uploader = self
            .upload_transport
            .as_ref()
            .ok_or_else(|| TelegramApiError::transport("Telegram file uploads are unavailable."))?;
        let mut fields = BTreeMap::new();
        fields.insert("chat_id".into(), params.chat_id.to_string());
        if let Some(tid) = params.thread_id {
            fields.insert("message_thread_id".into(), tid.to_string());
        }
        if let Some(cap) = params.caption.filter(|c| !c.is_empty()) {
            fields.insert("caption".into(), cap);
        }
        let res = uploader
            .upload(
                "sendDocument",
                fields,
                TelegramUploadFile {
                    field: "document".into(),
                    bytes: params.bytes,
                    name: params.name,
                    mime_type: params.mime_type.unwrap_or_else(|| "application/octet-stream".into()),
                },
                TelegramRequestOptions::default(),
            )
            .await?;
        unwrap_response(res)
    }

    pub async fn send_voice(&self, params: SendVoiceParams) -> Result<TelegramMessage, TelegramApiError> {
        let uploader = self
            .upload_transport
            .as_ref()
            .ok_or_else(|| TelegramApiError::transport("Telegram voice uploads are unavailable."))?;
        let mut fields = BTreeMap::new();
        fields.insert("chat_id".into(), params.chat_id.to_string());
        if let Some(tid) = params.thread_id {
            fields.insert("message_thread_id".into(), tid.to_string());
        }
        if let Some(cap) = params.caption.filter(|c| !c.is_empty()) {
            fields.insert("caption".into(), cap);
        }
        let res = uploader
            .upload(
                "sendVoice",
                fields,
                TelegramUploadFile {
                    field: "voice".into(),
                    bytes: params.bytes,
                    name: params.name.unwrap_or_else(|| "aiden-voice.ogg".into()),
                    mime_type: params.mime_type.unwrap_or_else(|| "audio/ogg".into()),
                },
                TelegramRequestOptions::default(),
            )
            .await?;
        unwrap_response(res)
    }

    pub async fn set_my_commands(&self, commands: &[TelegramBotCommand]) -> Result<(), TelegramApiError> {
        let mut body = Map::new();
        body.insert("commands".into(), json!(commands));
        body.insert("scope".into(), json!({ "type": "all_private_chats" }));
        let res = self.call_with_abort("setMyCommands", body, None).await?;
        unwrap_result(res)?;
        Ok(())
    }

    pub async fn send_message(&self, params: SendMessageParams) -> Result<TelegramMessage, TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(params.chat_id));
        if let Some(tid) = params.thread_id {
            body.insert("message_thread_id".into(), json!(tid));
        }
        body.insert("text".into(), json!(params.text));
        if let Some(pm) = params.parse_mode {
            body.insert("parse_mode".into(), json!(pm));
        }
        if let Some(rm) = params.reply_markup {
            body.insert("reply_markup".into(), rm);
        }
        if params.disable_preview {
            body.insert("disable_web_page_preview".into(), json!(true));
        }
        let res = self.call_with_abort("sendMessage", body, None).await?;
        unwrap_response(res)
    }

    pub async fn send_rich_message(&self, params: SendRichMessageParams) -> Result<TelegramMessage, TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(params.chat_id));
        if let Some(tid) = params.thread_id {
            body.insert("message_thread_id".into(), json!(tid));
        }
        body.insert("rich_message".into(), json!({ "markdown": params.markdown, "skip_entity_detection": true }));
        if let Some(rm) = params.reply_markup {
            body.insert("reply_markup".into(), rm);
        }
        let res = self.call_with_abort("sendRichMessage", body, None).await?;
        unwrap_response(res)
    }

    pub async fn send_rich_message_draft(&self, params: SendRichMessageDraftParams) -> Result<(), TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(params.chat_id));
        body.insert("draft_id".into(), json!(params.draft_id));
        if let Some(tid) = params.thread_id {
            body.insert("message_thread_id".into(), json!(tid));
        }
        body.insert("rich_message".into(), json!({ "markdown": params.markdown, "skip_entity_detection": true }));
        let res = self.call_with_abort("sendRichMessageDraft", body, None).await?;
        unwrap_result(res)?;
        Ok(())
    }

    pub async fn edit_message_text(&self, params: EditMessageTextParams) -> Result<TelegramMessage, TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(params.chat_id));
        body.insert("message_id".into(), json!(params.message_id));
        body.insert("text".into(), json!(params.text));
        if let Some(pm) = params.parse_mode {
            body.insert("parse_mode".into(), json!(pm));
        }
        if let Some(rm) = params.reply_markup {
            body.insert("reply_markup".into(), rm);
        }
        if params.disable_preview {
            body.insert("disable_web_page_preview".into(), json!(true));
        }
        let res = self.call_with_abort("editMessageText", body, None).await?;
        unwrap_response(res)
    }

    pub async fn edit_message_reply_markup(
        &self,
        chat_id: i64,
        message_id: i64,
        reply_markup: Option<TelegramInlineKeyboardMarkup>,
    ) -> Result<(), TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(chat_id));
        body.insert("message_id".into(), json!(message_id));
        body.insert("reply_markup".into(), json!(reply_markup.unwrap_or_default()));
        let res = self.call_with_abort("editMessageReplyMarkup", body, None).await?;
        unwrap_result(res)?;
        Ok(())
    }

    pub async fn send_chat_action(
        &self,
        chat_id: i64,
        action: &str,
        thread_id: Option<i64>,
    ) -> Result<(), TelegramApiError> {
        let mut body = Map::new();
        body.insert("chat_id".into(), json!(chat_id));
        body.insert("action".into(), json!(action));
        if let Some(tid) = thread_id {
            body.insert("message_thread_id".into(), json!(tid));
        }
        let res = self.call_with_abort("sendChatAction", body, None).await?;
        unwrap_result(res)?;
        Ok(())
    }

    pub async fn answer_callback_query(&self, id: &str, text: Option<&str>) -> Result<(), TelegramApiError> {
        let mut body = Map::new();
        body.insert("callback_query_id".into(), json!(id));
        if let Some(t) = text.filter(|s| !s.is_empty()) {
            body.insert("text".into(), json!(t));
        }
        let res = self.call_with_abort("answerCallbackQuery", body, None).await?;
        unwrap_result(res)?;
        Ok(())
    }
}

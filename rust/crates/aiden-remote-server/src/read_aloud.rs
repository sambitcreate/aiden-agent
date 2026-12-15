//! Remote Read Aloud routes (`/read-aloud`, `/chats/:id/read-aloud*`), matching
//! `main/services/aiden-remote-router.ts` and `main/services/aiden-remote-tts.ts`.

use std::sync::Arc;

use aiden_json::Value;
use aiden_remote_host::error::{HostError, HostResult};
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_tts::remote_tts::{AidenRemoteTtsService, RemoteTtsAuthority, RemoteTtsError};

use crate::devices::Devices;

/// Parsed `/read-aloud` or `/chats/{chatId}/read-aloud*` route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadAloudRoute<'a> {
    /// `GET /read-aloud`.
    GlobalStatus,
    /// `/chats/{chatId}/read-aloud`.
    Chat {
        /// Chat identifier.
        chat_id: &'a str,
    },
    /// `/chats/{chatId}/read-aloud/stop`.
    Stop {
        /// Chat identifier.
        chat_id: &'a str,
    },
    /// `/chats/{chatId}/read-aloud/audio/{jobId}/{segment}/{offset}`.
    Audio {
        /// Chat identifier.
        chat_id: &'a str,
        /// Synthesis job identifier.
        job_id: &'a str,
        /// Audio segment index.
        segment: usize,
        /// Byte offset inside the segment.
        offset: usize,
    },
}

fn is_chat_id(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn is_job_id(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn parse_digits(value: &str, max_len: usize) -> Option<usize> {
    if value.is_empty() || value.len() > max_len || !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse::<usize>().ok()
}

/// Matches TS `readAloudChatMatch` / `readAloudStopMatch` / `readAloudAudioMatch` and
/// `(path === "/read-aloud" && request.method === "GET")`.
#[must_use]
pub fn match_read_aloud_route<'a>(method: &str, path: &'a str) -> Option<ReadAloudRoute<'a>> {
    if path == "/read-aloud" && method == "GET" {
        return Some(ReadAloudRoute::GlobalStatus);
    }
    let rest = path.strip_prefix("/chats/")?;
    let (chat_id, tail) = rest.split_once('/')?;
    if !is_chat_id(chat_id) {
        return None;
    }
    if tail == "read-aloud" {
        return Some(ReadAloudRoute::Chat { chat_id });
    }
    if tail == "read-aloud/stop" {
        return Some(ReadAloudRoute::Stop { chat_id });
    }
    let audio_rest = tail.strip_prefix("read-aloud/audio/")?;
    let mut parts = audio_rest.split('/');
    let job_id = parts.next()?;
    let segment_str = parts.next()?;
    let offset_str = parts.next()?;
    if parts.next().is_some() || !is_job_id(job_id) {
        return None;
    }
    let segment = parse_digits(segment_str, 5)?;
    let offset = parse_digits(offset_str, 9)?;
    Some(ReadAloudRoute::Audio { chat_id, job_id, segment, offset })
}

/// Playback-only Read Aloud port mounted on [`crate::router::RouterExtensions::read_aloud`].
///
/// Mirrors `Pick<AidenRemoteTtsService, "status" | "start" | "read" | "stop">` in
/// `main/services/aiden-remote-router.ts`. Implemented directly by
/// [`aiden_tts::remote_tts::AidenRemoteTtsService`].
pub trait RemoteReadAloudHost: Send + Sync {
    /// `GET /read-aloud` or `GET /chats/:id/read-aloud`.
    fn status(&self, authority: Option<Arc<dyn RemoteTtsAuthority>>) -> BoxFut<'_, HostResult<Value>>;

    /// `POST /chats/:id/read-aloud`.
    fn start(&self, authority: Arc<dyn RemoteTtsAuthority>, body: Value) -> BoxFut<'_, HostResult<Value>>;

    /// `GET /chats/:id/read-aloud/audio/:jobId/:segment/:offset`.
    fn read(
        &self,
        authority: Arc<dyn RemoteTtsAuthority>,
        job_id: String,
        segment: usize,
        offset: usize,
    ) -> BoxFut<'_, HostResult<Value>>;

    /// `POST /chats/:id/read-aloud/stop`.
    fn stop(&self, authority: Arc<dyn RemoteTtsAuthority>, body: Value) -> HostResult<Value>;
}

fn map_tts_error(error: RemoteTtsError) -> HostError {
    let code = ErrorCode::parse(&error.code).unwrap_or(ErrorCode::InternalError);
    HostError::service(code, error.message, error.status)
}

fn to_aiden_json<T: serde::Serialize>(value: &T) -> HostResult<Value> {
    let serialized = serde_json::to_string(value)
        .map_err(|_| HostError::service(ErrorCode::InternalError, "Failed to encode Read Aloud response.", 500))?;
    aiden_json::parse(&serialized)
        .map_err(|_| HostError::service(ErrorCode::InternalError, "Failed to encode Read Aloud response.", 500))
}

fn to_serde_json(value: &Value) -> HostResult<serde_json::Value> {
    let serialized = aiden_json::to_string(value);
    serde_json::from_str(&serialized)
        .map_err(|_| HostError::service(ErrorCode::InvalidRequest, "Invalid Read Aloud request.", 400))
}

impl RemoteReadAloudHost for AidenRemoteTtsService {
    fn status(&self, authority: Option<Arc<dyn RemoteTtsAuthority>>) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move {
            let status = AidenRemoteTtsService::status(self, authority.as_ref()).map_err(map_tts_error)?;
            to_aiden_json(&status)
        })
    }

    fn start(&self, authority: Arc<dyn RemoteTtsAuthority>, body: Value) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move {
            let input = to_serde_json(&body)?;
            let job = AidenRemoteTtsService::start(self, &authority, &input).map_err(map_tts_error)?;
            to_aiden_json(&job)
        })
    }

    fn read(
        &self,
        authority: Arc<dyn RemoteTtsAuthority>,
        job_id: String,
        segment: usize,
        offset: usize,
    ) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async move {
            let chunk =
                AidenRemoteTtsService::read(self, &authority, &job_id, segment, offset).map_err(map_tts_error)?;
            to_aiden_json(&chunk)
        })
    }

    fn stop(&self, authority: Arc<dyn RemoteTtsAuthority>, body: Value) -> HostResult<Value> {
        let input = to_serde_json(&body)?;
        AidenRemoteTtsService::stop(self, &authority, &input).map_err(map_tts_error)?;
        Ok(aiden_json::json!({ "ok": true }))
    }
}

/// Authority adapter constructed by the router for each `/chats/:id/read-aloud*` call.
pub(crate) struct RouterReadAloudAuthority {
    pub(crate) device_id: String,
    pub(crate) chat_id: String,
    pub(crate) devices: Arc<dyn Devices>,
    pub(crate) authorize_fn: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

impl RemoteTtsAuthority for RouterReadAloudAuthority {
    fn device_id(&self) -> &str {
        &self.device_id
    }

    fn chat_id(&self) -> &str {
        &self.chat_id
    }

    fn current(&self) -> bool {
        self.devices.acquire(&self.device_id, false).is_ok()
    }

    fn authorize(&self) -> Result<(), String> {
        (self.authorize_fn)()
    }
}

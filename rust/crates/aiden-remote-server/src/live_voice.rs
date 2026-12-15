//! `live:voice` routes (`main/services/aiden-remote-router.ts`, Remote contract rev 72).
//!
//! The router authenticates the phone and hands the request here: call admission, whole-chunk
//! microphone audio, camera stills, the event stream and the hang-up. The relay itself lives in
//! `aiden-live::remote_live_voice`, shared by every host.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_json::Value;
use aiden_live::remote_live_voice::{
    AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES, AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES,
    AidenRemoteLiveVoiceAuthority, AidenRemoteLiveVoiceError, AidenRemoteLiveVoiceEvent, AidenRemoteLiveVoiceService,
    AidenRemoteLiveVoiceStatus, AidenRemoteLiveVoiceSubscription, is_aiden_remote_live_voice_session_id,
};
use aiden_remote_host::error::{HostError, HostResult, ServiceError};
use aiden_remote_host::streams::service::Pull;
use aiden_remote_proto::ErrorCode;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::devices::Devices;
use crate::http::Reply;
use crate::sse::{SseCursor, SseTiming, open_cursor_sse_boxed};

/// One `/live*` route.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveVoiceRoute<'a> {
    /// `/live`.
    Status,
    /// `/live/sessions`.
    Sessions,
    /// `/live/sessions/{id}` and its one action.
    Session {
        /// The call.
        id: &'a str,
        /// `events`, `audio`, `frames`, or none.
        part: Option<&'a str>,
    },
}

/// The Live route `path` names, when it is one.
#[must_use]
pub fn live_voice_route(path: &str) -> Option<LiveVoiceRoute<'_>> {
    match path {
        "/live" => return Some(LiveVoiceRoute::Status),
        "/live/sessions" => return Some(LiveVoiceRoute::Sessions),
        _ => {}
    }
    let rest = path.strip_prefix("/live/sessions/")?;
    let (id, part) = rest.split_once('/').map_or((rest, None), |(id, part)| (id, Some(part)));
    (is_aiden_remote_live_voice_session_id(id) && part.is_none_or(|part| matches!(part, "events" | "audio" | "frames")))
        .then_some(LiveVoiceRoute::Session { id, part })
}

/// The wire error of a refused call.
pub(crate) fn host_error(error: AidenRemoteLiveVoiceError) -> HostError {
    let code = ErrorCode::parse(error.code).unwrap_or(ErrorCode::InternalError);
    let mut service = ServiceError::new(code, error.message, error.status);
    if let Some(seconds) = error.retry_after_seconds {
        service = service.retryable().detail("retryAfterSeconds", seconds as f64);
    }
    service.into()
}

/// `GET /live`'s body.
pub(crate) fn status_json(status: &AidenRemoteLiveVoiceStatus) -> Value {
    match status {
        AidenRemoteLiveVoiceStatus::Available { camera, max_duration_seconds } => aiden_json::json!({
            "available": true, "camera": camera, "maxDurationSeconds": max_duration_seconds
        }),
        AidenRemoteLiveVoiceStatus::Unavailable { reason, message } => aiden_json::json!({
            "available": false, "reason": reason.as_str(), "message": message
        }),
    }
}

/// A raw upload a call takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiveVoiceUpload {
    Audio,
    Frame,
}

impl LiveVoiceUpload {
    /// The most bytes one post may carry.
    pub(crate) fn limit(self) -> usize {
        match self {
            Self::Audio => AIDEN_REMOTE_LIVE_VOICE_MAX_AUDIO_POST_BYTES,
            Self::Frame => AIDEN_REMOTE_LIVE_VOICE_MAX_FRAME_BYTES,
        }
    }

    /// Refuses any media type but the upload's own, before its body is read.
    pub(crate) fn require_type(self, content_type: Option<&str>) -> HostResult<()> {
        let media = content_type.and_then(|value| value.split(';').next()).unwrap_or_default().trim();
        let (expected, message) = match self {
            Self::Audio => ("application/octet-stream", "Live audio is sent as application/octet-stream."),
            Self::Frame => ("image/jpeg", "A Live camera still is sent as image/jpeg."),
        };
        if media.eq_ignore_ascii_case(expected) {
            Ok(())
        } else {
            Err(HostError::service(ErrorCode::InvalidRequest, message, 415))
        }
    }

    /// A body read failure, with the limit explained.
    pub(crate) fn body_error(self, error: HostError) -> HostError {
        if error.code() != Some(ErrorCode::PayloadTooLarge) {
            return error;
        }
        let message = match self {
            Self::Audio => "Post at most 400 ms of Live audio at a time.",
            Self::Frame => "That camera still is too large.",
        };
        HostError::service(ErrorCode::PayloadTooLarge, message, 413)
    }
}

/// The paired phone behind a call: current while its device authorization can still be acquired.
pub(crate) struct DeviceAuthority {
    pub(crate) devices: Arc<dyn Devices>,
    pub(crate) device_id: String,
}

impl AidenRemoteLiveVoiceAuthority for DeviceAuthority {
    fn device_id(&self) -> String {
        self.device_id.clone()
    }

    fn current(&self) -> bool {
        self.devices.acquire(&self.device_id, false).is_ok()
    }
}

/// One call's events as `event:`/`data:` frames.
struct LiveVoiceCursor {
    authority: Arc<dyn AidenRemoteLiveVoiceAuthority>,
    subscription: AidenRemoteLiveVoiceSubscription,
    wake: Arc<Notify>,
}

fn event_frame(event: &AidenRemoteLiveVoiceEvent) -> String {
    format!("event: {}\ndata: {}\n\n", event.type_name(), aiden_json::to_string(&event.to_value()))
}

impl SseCursor for LiveVoiceCursor {
    fn pull(&mut self) -> Pull {
        // A revoked phone hears nothing more, not even what was already queued.
        if !self.authority.current() {
            return Pull::Abort;
        }
        let pulled = self.subscription.pull();
        match (pulled.events.is_empty(), pulled.end) {
            (false, _) => Pull::Frames(pulled.events.iter().map(event_frame).collect()),
            (true, true) => Pull::End,
            (true, false) => Pull::Wait,
        }
    }

    fn changed(&mut self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async move {
            self.wake.notified().await;
            true
        })
    }

    fn close(&mut self, _finished: bool) {
        self.subscription.close();
    }
}

/// `serveEvents(authority, sessionId, response)`.
pub(crate) fn open_live_voice_sse(
    service: &AidenRemoteLiveVoiceService,
    authority: Arc<dyn AidenRemoteLiveVoiceAuthority>,
    session_id: &str,
    timing: SseTiming,
    shutdown: CancellationToken,
) -> HostResult<Reply> {
    let wake = Arc::new(Notify::new());
    let notify = Arc::clone(&wake);
    // `notify_one` keeps a permit, so an event queued between a pull and its wait is not missed.
    let subscription =
        service.subscribe(&authority, session_id, Arc::new(move || notify.notify_one())).map_err(host_error)?;
    let cursor = LiveVoiceCursor { authority, subscription, wake };
    Ok(open_cursor_sse_boxed(Box::new(cursor), timing, shutdown, None, Vec::new()))
}

//! The five phone routes of contract revision 76: `PUT`/`DELETE /device/push`,
//! `POST /device/push/test` and `PUT`/`DELETE /device/push/live-activities/{runId}`.

use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_remote_crypto::push_pairing_tag;
use aiden_remote_host::state::PushDevice;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::push::{PushPlatform, PushRegistration, parse_live_activity_token};
use aiden_remote_proto::{Capability, ErrorCode, ProtoError};
use sha2::{Digest, Sha256};

use super::service::PushService;
use crate::chats::ChatAccess;
use crate::devices::{self, Device};
use crate::http::{Reply, empty_reply, endpoint_unavailable, idempotency_key, invalid, require_no_query};
use crate::router::{Ctx, Request, Router, header_value, read_json_body, require_chat_access};

const MAX_REGISTRATION_BYTES: usize = 8_192;
const MAX_LIVE_ACTIVITY_BYTES: usize = 2_048;
const MAX_REMEMBERED_ANSWERS: usize = 512;

/// A route's answer: a status and maybe a body.
type Answer = (u16, Option<Value>);

struct Remembered {
    key: String,
    /// SHA-256 of the request, which holds a device token.
    request: [u8; 32],
    /// Held by the request at work; filled once it succeeded.
    answer: Arc<tokio::sync::Mutex<Option<Answer>>>,
}

/// What the push routes serve from (`push` and `pushCoordination`). The LAN and Tailscale
/// listeners share one, so a retry over the other link still counts as the same request.
pub struct PushRoutes {
    service: PushService,
    remembered: Mutex<VecDeque<Remembered>>,
    /// Registration changes happen one at a time.
    changes: tokio::sync::Mutex<()>,
}

fn refused(code: ErrorCode, message: &str, status: u16) -> HostError {
    HostError::service(code, message, status)
}

fn unreadable(error: &ProtoError) -> HostError {
    invalid(error.message())
}

/// Why a phone or computer may not have `push:alerts` here.
pub(crate) fn refusal(desktop: bool) -> HostError {
    if desktop {
        refused(ErrorCode::CapabilityDenied, "Mobile push alerts are for paired phones.", 403)
    } else {
        refused(ErrorCode::NotFound, "Mobile push alerts are unavailable on this Aiden installation.", 404)
    }
}

impl PushRoutes {
    /// Routes over `service`.
    pub fn new(service: PushService) -> Arc<Self> {
        Arc::new(Self { service, remembered: Mutex::default(), changes: tokio::sync::Mutex::default() })
    }

    /// The service behind the routes.
    pub fn service(&self) -> &PushService {
        &self.service
    }

    /// `runPushIdempotent`: a repeated key gets the first answer. A failure is not remembered.
    async fn once(
        &self,
        key: String,
        request: &Value,
        work: impl Future<Output = HostResult<Answer>>,
    ) -> HostResult<Answer> {
        let request: [u8; 32] = Sha256::digest(aiden_json::to_string(request)).into();
        let answer = {
            let mut remembered = self.remembered.lock().unwrap_or_else(PoisonError::into_inner);
            // An entry nobody works on and that has no answer failed: its key is free again.
            remembered
                .retain(|entry| entry.key != key || entry.answer.try_lock().map_or(true, |answer| answer.is_some()));
            match remembered.iter().find(|entry| entry.key == key) {
                Some(entry) if entry.request != request => {
                    return Err(refused(
                        ErrorCode::IdempotencyConflict,
                        "This Idempotency-Key was already used with a different request.",
                        409,
                    ));
                }
                Some(entry) => Err(Arc::clone(&entry.answer)),
                None => {
                    let answer = Arc::new(tokio::sync::Mutex::new(None));
                    let held = Arc::clone(&answer).try_lock_owned();
                    remembered.push_back(Remembered { key, request, answer: Arc::clone(&answer) });
                    if remembered.len() > MAX_REMEMBERED_ANSWERS {
                        remembered.pop_front();
                    }
                    held.map_err(|_| answer)
                }
            }
        };
        let mut answer = match answer {
            Ok(held) => held,
            Err(at_work) => at_work.lock_owned().await,
        };
        if let Some(answer) = &*answer {
            return Ok(answer.clone());
        }
        let result = work.await?;
        *answer = Some(result.clone());
        Ok(result)
    }

    async fn registration(&self, device_id: &str) -> HostResult<Option<PushDevice>> {
        let devices = self.service.registry().list_push_devices().await?;
        Ok(devices.into_iter().find(|device| device.device_id == device_id))
    }

    async fn register(&self, device_id: &str, wanted: PushRegistration) -> HostResult<Answer> {
        let _change = self.changes.lock().await;
        let previous = self.registration(device_id).await?;
        let stored = self.service.registry().set_device_push(device_id, wanted).await?;
        let now = &stored.registration;
        if previous.is_some_and(|device| {
            let before = &device.push.registration;
            before.token != now.token || before.platform != now.platform
        }) {
            self.service.revoke_device(device_id);
        }
        let key = now.preview_key_bytes().ok_or_else(|| invalid("Push previewKey must decode to exactly 32 bytes."))?;
        let pairing = push_pairing_tag(&key).map_err(|error| HostError::msg(error.to_string()))?;
        let mut body = Object::new();
        body.insert("enabled", true.into());
        body.insert("pairing", pairing.into());
        body.insert("updatedAt", stored.updated_at.into());
        Ok((200, Some(Value::Object(body))))
    }

    async fn unregister(&self, device_id: &str) -> HostResult<Answer> {
        let _change = self.changes.lock().await;
        self.service.registry().clear_device_push(device_id, None).await?;
        self.service.revoke_device(device_id);
        Ok((200, Some(aiden_json::json!({ "enabled": false }))))
    }

    async fn test(&self, device_id: &str) -> HostResult<Answer> {
        if self.registration(device_id).await?.is_none() {
            return Err(refused(
                ErrorCode::PushNotEnabled,
                "Turn on push notifications for this device before sending a test alert.",
                409,
            ));
        }
        let (service, device_id) = (self.service.clone(), device_id.to_owned());
        // The phone learns from the alert itself, not from this answer.
        tokio::spawn(async move { service.send_test(&device_id).await });
        Ok((202, Some(aiden_json::json!({ "queued": true }))))
    }

    async fn follow_run(&self, device_id: &str, run_id: &str, token: &str) -> HostResult<Answer> {
        let _change = self.changes.lock().await;
        let Some(device) = self.registration(device_id).await? else {
            return Err(refused(
                ErrorCode::PushNotEnabled,
                "Turn on push notifications for this iOS device before registering a Live Activity.",
                409,
            ));
        };
        if device.push.registration.platform != PushPlatform::Ios {
            return Err(invalid("Live Activity push updates are only supported on iOS devices."));
        }
        self.service.register_live_activity(device_id, run_id, token);
        Ok((204, None))
    }

    async fn unfollow_run(&self, device_id: &str, run_id: &str) -> HostResult<Answer> {
        let _change = self.changes.lock().await;
        self.service.remove_live_activity(device_id, run_id);
        Ok((204, None))
    }
}

impl Router {
    /// `pushAlertsWired`: the routes, while a relay is set up.
    fn push_routes(&self) -> Option<&Arc<PushRoutes>> {
        self.extensions().push.as_ref().filter(|push| push.service.is_configured())
    }

    /// Whether `device` is offered `push:alerts`.
    pub(crate) fn offers_push_alerts(&self, device: &Device) -> bool {
        !device.is_desktop() && self.push_routes().is_some()
    }

    fn push_answer(&self, request: &Request, (status, body): Answer) -> HostResult<Reply> {
        if let Some(body) = body {
            return self.json(request, status, &body);
        }
        let mut reply = empty_reply(status);
        reply.headers.retain(|(name, _)| name != "content-type");
        Ok(reply)
    }

    /// The phone, the routes and the key every push request starts with.
    async fn push_request(
        &self,
        request: &Request,
        ctx: &mut Ctx,
        (path, query): (&str, &str),
        phones_only: HostError,
    ) -> HostResult<(Device, Arc<PushRoutes>, String)> {
        require_no_query(query)?;
        let device = self.authenticate(request, ctx, &[Capability::PushAlerts], path).await?;
        if device.is_desktop() {
            return Err(phones_only);
        }
        let push = Arc::clone(self.push_routes().ok_or_else(|| refusal(false))?);
        let key = idempotency_key(header_value(request, "idempotency-key"))?;
        let key = format!("{}\0{}:{path}\0{key}", device.id, request.method);
        Ok((device, push, key))
    }

    /// `PUT` and `DELETE /device/push`, and `POST /device/push/test`.
    pub(crate) async fn device_push_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        target: (&str, &str),
    ) -> HostResult<Reply> {
        let (device, push, key) = self.push_request(request, ctx, target, refusal(true)).await?;
        let answer = match request.method.as_str() {
            "PUT" => {
                let body = read_json_body(request, MAX_REGISTRATION_BYTES).await?;
                let wanted = PushRegistration::parse(&body).map_err(|error| unreadable(&error))?;
                let sent = Value::Object(wanted.to_object());
                push.once(key, &sent, push.register(&device.id, wanted)).await?
            }
            "DELETE" => push.once(key, &Value::Null, push.unregister(&device.id)).await?,
            _ => push.once(key, &Value::Null, push.test(&device.id)).await?,
        };
        self.push_answer(request, answer)
    }

    /// `PUT` and `DELETE /device/push/live-activities/{runId}`.
    pub(crate) async fn live_activity_push_route(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        target: (&str, &str),
        run_id: &str,
    ) -> HostResult<Reply> {
        let phones_only =
            refused(ErrorCode::CapabilityDenied, "Live Activity push updates are for paired phones.", 403);
        let (device, push, key) = self.push_request(request, ctx, target, phones_only).await?;
        if request.method == "DELETE" {
            let answer = push.once(key, &Value::Null, push.unfollow_run(&device.id, run_id)).await?;
            return self.push_answer(request, answer);
        }
        if !device.has(Capability::ChatRead) || !device.has(Capability::RunsObserve) {
            return Err(devices::capability_denied());
        }
        let (Some(runs), Some(chats)) = (&self.extensions().host_runs, &self.deps().chats) else {
            return Err(endpoint_unavailable());
        };
        let chat_id = runs.chat_id_for_run(run_id)?;
        require_chat_access(chats, &device, &chat_id, ChatAccess::Read, "stream").await?;
        let body = read_json_body(request, MAX_LIVE_ACTIVITY_BYTES).await?;
        let token = parse_live_activity_token(&body).map_err(|error| unreadable(&error))?;
        let follow = async {
            if !runs.is_run_active(run_id) {
                let gone = "This run is no longer active on this computer.";
                return Err(refused(ErrorCode::RunGone, gone, 404));
            }
            push.follow_run(&device.id, run_id, &token).await
        };
        let answer = push.once(key, &body, follow).await?;
        self.push_answer(request, answer)
    }
}

//! Android foldable posture and iPhone Duo hinge commands.
//! Port of `renderer/lib/device-{fold,duo-control}.ts`.
//!
//! The TypeScript controllers own timers and promises. Here the host runs the requests these state
//! machines hand out, answers with the id it was given, and calls `poll` with the current time.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::stream_core::device_hub_url;
use crate::shared::{DeviceOrientationValue, DeviceStreamGrant};

// ---------------------------------------------------------------------------
// Android foldables (`device-fold.ts`)
// ---------------------------------------------------------------------------

/// A posture serve-emu reports. Only `Closed` and `Opened` can be asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldPosture {
    Closed,
    HalfOpened,
    Opened,
    Flipped,
    Tent,
}

impl FoldPosture {
    /// 0 when closed and 180 otherwise, the angle shown when the emulator reports none.
    pub fn default_angle_deg(self) -> f64 {
        if self == Self::Closed { 0.0 } else { 180.0 }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "closed" => Some(Self::Closed),
            "half_opened" => Some(Self::HalfOpened),
            "opened" => Some(Self::Opened),
            "flipped" => Some(Self::Flipped),
            "tent" => Some(Self::Tent),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::HalfOpened => "half_opened",
            Self::Opened => "opened",
            Self::Flipped => "flipped",
            Self::Tent => "tent",
        }
    }
}

/// The posture a fold command left the emulator in.
#[derive(Debug, Clone, PartialEq)]
pub struct FoldState {
    pub posture: FoldPosture,
    pub angle_deg: f64,
}

/// What `/api/fold` reports (`AndroidFoldState`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AndroidFoldState {
    /// The emulator has a hinge sensor.
    pub supported: bool,
    pub posture: Option<FoldPosture>,
    /// Degrees, 0 folded flat to 180 open; `None` when the emulator did not report it.
    pub hinge_angle: Option<f64>,
}

pub const ANDROID_FOLD_RETRY_MS: i64 = 3_000;
pub const ANDROID_FOLD_TIMEOUT_MS: i64 = 12_000;
pub const ANDROID_FOLD_TIMEOUT_MESSAGE: &str = "Fold command timed out.";
const UNEXPECTED_FOLD: &str = "Unexpected Android fold response.";

/// `parseAndroidFold`: anything but a well-formed answer is refused.
pub fn parse_fold_response(payload: &Value) -> Result<AndroidFoldState, String> {
    parse_fold(payload).ok_or_else(|| UNEXPECTED_FOLD.to_owned())
}

fn parse_fold(payload: &Value) -> Option<AndroidFoldState> {
    if payload.get("ok")? != &Value::Bool(true) {
        return None;
    }
    let fold = payload.get("fold")?.as_object()?;
    let posture = match fold.get("posture")? {
        Value::Null => None,
        posture => Some(FoldPosture::parse(posture.as_str()?)?),
    };
    let hinge_angle = match fold.get("hingeAngle")? {
        Value::Null => None,
        angle => Some(angle.as_f64().filter(|angle| angle.is_finite())?),
    };
    Some(AndroidFoldState { supported: fold.get("supported")?.as_bool()?, posture, hinge_angle })
}

/// The hinge angle to render. `None` when unsupported.
pub fn android_fold_angle(state: Option<&AndroidFoldState>) -> Option<f64> {
    let state = state.filter(|state| state.supported)?;
    Some(state.hinge_angle.unwrap_or_else(|| state.posture.map_or(180.0, FoldPosture::default_angle_deg)))
}

/// The proxied `/api/fold` URL for one emulator.
pub fn android_fold_url(grant: &DeviceStreamGrant, host_id: &str, device_id: &str) -> String {
    let query: String = url::form_urlencoded::byte_serialize(device_id.as_bytes()).collect();
    device_hub_url(grant, &format!("/vendor/serve-emu/api/fold?device={query}"), host_id, false)
}

/// The POST body of a fold command; a read is a GET without one.
pub fn android_fold_body(posture: FoldPosture) -> String {
    serde_json::json!({ "posture": posture.as_str() }).to_string()
}

/// Reads one `/api/fold` answer. A refusal carries serve-emu's own message.
pub fn read_android_fold_response(status: u16, payload: Option<&Value>) -> Result<AndroidFoldState, String> {
    if !(200..300).contains(&status) {
        let error = payload.and_then(|p| p.get("error")).and_then(Value::as_str).filter(|error| !error.is_empty());
        return Err(error.map_or_else(|| format!("Fold command failed ({status})."), str::to_owned));
    }
    parse_fold_response(payload.unwrap_or(&Value::Null))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AndroidFoldSnapshot {
    pub fold: Option<AndroidFoldState>,
    /// The angle to render, moving ahead of a pending command.
    pub angle: Option<f64>,
    pub pending: bool,
    pub error: Option<String>,
}

/// `createAndroidFoldController`. Every request it hands out has an id; an answer to an id that is
/// no longer current is dropped.
#[derive(Debug, Clone, Default)]
pub struct AndroidFoldController {
    state: AndroidFoldSnapshot,
    next_id: u64,
    reading: Option<u64>,
    writing: Option<(u64, i64)>,
    retry_at: Option<i64>,
    before: Option<AndroidFoldState>,
    watching: bool,
    disposed: bool,
}

impl AndroidFoldController {
    pub fn snapshot(&self) -> &AndroidFoldSnapshot {
        &self.state
    }

    /// Whether the answer to `id` still counts. The host aborts a request that stops being current.
    pub fn is_current(&self, id: u64) -> bool {
        self.reading == Some(id) || self.writing.is_some_and(|(writing, _)| writing == id)
    }

    /// Reads now and keeps retrying until a read lands. Call again when the screen size changes.
    /// Returns the read to run.
    pub fn watch(&mut self) -> Option<u64> {
        self.watching = true;
        self.read()
    }

    /// Stops reading; a command already sent still settles.
    pub fn pause(&mut self) {
        self.watching = false;
        self.stop_reading();
    }

    pub fn dispose(&mut self) {
        self.disposed = true;
        self.pause();
        self.writing = None;
    }

    fn stop_reading(&mut self) {
        self.reading = None;
        self.retry_at = None;
    }

    fn take_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn read(&mut self) -> Option<u64> {
        self.stop_reading();
        // A command in flight re-reads when it settles.
        if !self.watching || self.disposed || self.state.pending {
            return None;
        }
        let id = self.take_id();
        self.reading = Some(id);
        Some(id)
    }

    pub fn finish_read(&mut self, id: u64, result: Result<AndroidFoldState, String>, now_ms: i64) {
        if self.reading != Some(id) {
            return;
        }
        self.reading = None;
        match result {
            Ok(fold) => {
                self.state.angle = android_fold_angle(Some(&fold));
                self.state.fold = Some(fold);
            }
            Err(_) => self.retry_at = Some(now_ms + ANDROID_FOLD_RETRY_MS),
        }
    }

    /// Starts one fold command. `None` while one is pending or the emulator has no hinge.
    pub fn change(&mut self, posture: FoldPosture, now_ms: i64) -> Option<u64> {
        if self.disposed || self.state.pending || !self.state.fold.is_some_and(|fold| fold.supported) {
            return None;
        }
        self.stop_reading();
        self.before = self.state.fold;
        self.state.pending = true;
        self.state.error = None;
        self.state.angle = Some(posture.default_angle_deg());
        let id = self.take_id();
        self.writing = Some((id, now_ms + ANDROID_FOLD_TIMEOUT_MS));
        Some(id)
    }

    /// Settles a command and returns the read that confirms it.
    pub fn finish_write(&mut self, id: u64, result: Result<AndroidFoldState, String>) -> Option<u64> {
        if self.writing.is_none_or(|(writing, _)| writing != id) {
            return None;
        }
        self.writing = None;
        match result {
            Ok(fold) => {
                self.state.angle = android_fold_angle(Some(&fold));
                self.state.fold = Some(fold);
            }
            Err(error) => {
                self.state.angle = android_fold_angle(self.before.as_ref());
                let fallback = "Could not change the fold posture.";
                self.state.error = Some(if error.is_empty() { fallback.to_owned() } else { error });
            }
        }
        self.state.pending = false;
        self.read()
    }

    /// Times out a stuck command and starts the read that is due.
    pub fn poll(&mut self, now_ms: i64) -> Option<u64> {
        if let Some((id, deadline)) = self.writing
            && now_ms >= deadline
        {
            return self.finish_write(id, Err(ANDROID_FOLD_TIMEOUT_MESSAGE.to_owned()));
        }
        self.retry_at.is_some_and(|at| now_ms >= at).then(|| self.read()).flatten()
    }
}

// ---------------------------------------------------------------------------
// iPhone Duo (`device-duo-control.ts`)
// ---------------------------------------------------------------------------

/// Native hinge presets. Each one also sets the device's physical orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuoPose {
    Closed,
    Book,
    Open,
    Laptop,
    Tent,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DuoCommand {
    Angle(f64),
    Pose(DuoPose),
    Table(bool),
    /// Face up when true.
    Physical(bool),
    Orientation(DeviceOrientationValue),
}

/// The part of a Duo screen config the controls read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DuoScreen {
    /// 1 is the cover, 3 the inner display.
    pub screen_id: Option<u32>,
    pub orientation: DeviceOrientationValue,
    pub hinge_angle: Option<f64>,
    pub hinge_pose: Option<DuoPose>,
}

impl DuoScreen {
    fn angle(&self) -> f64 {
        self.hinge_angle.unwrap_or(if self.screen_id == Some(1) { 0.0 } else { 180.0 })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DuoFold {
    Closed,
    Half,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuoFoldState {
    pub fold: DuoFold,
    pub stand: bool,
    pub phone_vertical: bool,
    pub settled: bool,
}

/// Whether the reporting display is the one the fold shows: the cover when closed, the inner
/// display when open. An unsettled screen's orientation does not say how the phone is held.
pub fn duo_screen_settled(screen: &DuoScreen) -> bool {
    (screen.screen_id == Some(1)) == (screen.angle() == 0.0)
}

/// The fold the device is in and the way it is held. The inner panel is mounted a quarter turn
/// from the cover, so its landscape orientation means a vertical phone.
pub fn duo_fold_state(screen: &DuoScreen) -> DuoFoldState {
    let angle = screen.angle();
    let landscape =
        matches!(screen.orientation, DeviceOrientationValue::LandscapeLeft | DeviceOrientationValue::LandscapeRight);
    DuoFoldState {
        fold: if angle == 0.0 {
            DuoFold::Closed
        } else if angle == 180.0 {
            DuoFold::Open
        } else {
            DuoFold::Half
        },
        stand: matches!(screen.hinge_pose, Some(DuoPose::Laptop | DuoPose::Tent)),
        phone_vertical: if screen.screen_id == Some(1) { !landscape } else { landscape },
        settled: duo_screen_settled(screen),
    }
}

/// The rotation that holds the phone vertical or horizontal, read in the frame of the display
/// active when it arrives.
pub fn duo_hold_orientation(vertical: bool, screen_id: Option<u32>) -> DeviceOrientationValue {
    match (screen_id == Some(1), vertical) {
        (true, true) => DeviceOrientationValue::Portrait,
        (true, false) | (false, true) => DeviceOrientationValue::LandscapeLeft,
        (false, false) => DeviceOrientationValue::PortraitUpsideDown,
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DuoControlState {
    pub pending: bool,
    pub requested: Option<DuoCommand>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DuoRequest {
    pub request_id: u64,
    pub command: DuoCommand,
}

pub const DUO_CONTROL_TIMEOUT_MS: i64 = 5_000;

/// Sends one request to the helper; false when the input socket is down.
pub type DuoSend<'a> = &'a mut dyn FnMut(&DuoRequest) -> bool;

/// `createDuoControl`: one native transaction in flight. Hinge motion coalesces, presets replace
/// queued motion, and nothing replays after a reconnect.
#[derive(Debug, Clone, Default)]
pub struct DuoControl {
    state: DuoControlState,
    last_id: u64,
    active: Option<DuoRequest>,
    queued: Option<DuoCommand>,
    deadline: Option<i64>,
}

impl DuoControl {
    pub fn state(&self) -> &DuoControlState {
        &self.state
    }

    fn publish(&mut self, error: Option<String>) {
        self.state = DuoControlState {
            pending: self.active.is_some(),
            requested: self.queued.or(self.active.map(|active| active.command)),
            error,
        };
    }

    pub fn clear(&mut self, error: Option<String>) {
        self.deadline = None;
        self.active = None;
        self.queued = None;
        self.publish(error);
    }

    fn drain(&mut self, now_ms: i64, send: DuoSend<'_>) {
        let Some(command) = self.queued.take_if(|_| self.active.is_none()) else { return };
        self.last_id += 1;
        let request = DuoRequest { request_id: self.last_id, command };
        self.active = Some(request);
        self.deadline = Some(now_ms + DUO_CONTROL_TIMEOUT_MS);
        self.publish(None);
        if !send(&request) {
            self.clear(Some("Device is disconnected.".to_owned()));
        }
    }

    pub fn enqueue(&mut self, command: DuoCommand, now_ms: i64, send: DuoSend<'_>) {
        if let DuoCommand::Angle(angle) = command
            && !(0.0..=180.0).contains(&angle)
        {
            return;
        }
        self.queued = Some(command);
        if self.active.is_some() {
            self.publish(None);
        } else {
            self.drain(now_ms, send);
        }
    }

    /// The helper's answer to one request; `Err` carries its reason, if it gave one.
    pub fn receive(&mut self, request_id: u64, reply: Result<(), Option<String>>, now_ms: i64, send: DuoSend<'_>) {
        if self.active.is_none_or(|active| active.request_id != request_id) {
            return;
        }
        self.deadline = None;
        self.active = None;
        if let Err(error) = reply {
            let fallback = || "Device control failed. Its position is unknown.".to_owned();
            self.clear(Some(error.unwrap_or_else(fallback)));
        } else if self.queued.is_some() {
            self.drain(now_ms, send);
        } else {
            self.publish(None);
        }
    }

    pub fn poll(&mut self, now_ms: i64) {
        if self.deadline.is_some_and(|deadline| now_ms >= deadline) {
            self.clear(Some("Device control timed out. Its position is unknown.".to_owned()));
        }
    }

    /// Absolute deadline of the in-flight request, when one is active.
    pub fn deadline(&self) -> Option<i64> {
        self.deadline
    }
}

/// Degrees of hinge travel per unit of natural-log pinch scale.
pub const DUO_PINCH_DEGREES: f64 = 120.0;

/// `createDuoPinch`: a pinch keeps its own accumulator across asynchronous native readback.
#[derive(Debug, Clone, Default)]
pub struct DuoPinch {
    angle: Option<f64>,
}

impl DuoPinch {
    /// `hit` says whether the pinch started on the device, `angle` is the hinge's confirmed angle.
    pub fn begin(&mut self, hit: bool, angle: f64) -> bool {
        if hit {
            self.angle = Some(angle.clamp(0.0, 180.0));
        }
        hit
    }

    /// The new hinge angle, when the pinch moved it.
    pub fn move_by(&mut self, log_scale: f64) -> Option<f64> {
        let angle = self.angle.filter(|_| log_scale.is_finite())?;
        let next = (angle + log_scale * DUO_PINCH_DEGREES).clamp(0.0, 180.0);
        self.angle = Some(next);
        (next != angle).then_some(next)
    }

    /// True once per pinch.
    pub fn end(&mut self) -> bool {
        self.angle.take().is_some()
    }

    pub fn active(&self) -> bool {
        self.angle.is_some()
    }
}

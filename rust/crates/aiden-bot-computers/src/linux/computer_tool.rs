//! The Bot's `computer` tool (plan §8.6), on two lanes (`main/services/bot-computers/computer-tool.ts`).
//!
//! - VNC lane, the default: vision only, pixels of the newest capture.
//! - Guest driver lane: only for a computer whose base passed the guest driver's readiness probe
//!   (`host.guest_driver`). The screenshot and every coordinate action stay on VNC; `capture` with
//!   `app` also numbers that app's elements through a [`ComputerUseController`] over the guest
//!   bridge, and click, double_click and right_click take `element` instead of a coordinate.
//!   Typing and keys stay on VNC, one keysym model.
//!
//! - Person in control: nothing runs and nothing is captured; the call waits for Give back and
//!   returns the note to take a fresh capture.
//! - One Bot at a time on a computer several share: a call waits for its turn and gives it back when
//!   it ends, and before it waits for the person.
//! - Coordinates are pixels of the newest capture, scaled to the framebuffer; a capture taken
//!   before control changed hands, or before another Bot used the computer, no longer places a click.
//! - Captures are JPEG, at most 1280 px on the long side, quality 70 (G23).

use aiden_computer_use::controller::{ComputerUseController, ControllerError, authorize_allowed_computer_use_action};
use aiden_computer_use::driver::CuaDriverHostFactory;
use aiden_computer_use::safety::ComputerUseSafetyError;
use aiden_json::Value as AidenValue;
use async_trait::async_trait;
use base64::Engine as _;
use serde_json::Value;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

use crate::bounded_process::CancelToken;
use crate::control::{
    BOT_COMPUTER_GIVE_BACK_NOTE, BOT_COMPUTER_UNATTENDED_WAIT_MS, BotComputerControlRegistry,
    BotComputerGiveBackBudget, ControlRunError, SharedGiveBackBudget, bot_computer_unattended_gave_up,
    wait_for_bot_within,
};
use crate::linux::lease::{CombinedCancel, ComputerLease};
use crate::shared::{BotComputerController, BotComputerPointer};
use crate::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerScreen,
    BotComputerStartReason, CaptureFormat, CaptureOptions, KeyEvent, PointerEvent,
};

mod elements;
mod keystrokes;
mod schema;
mod state;

pub use elements::{
    BOT_COMPUTER_ELEMENT_LIMIT, BotComputerElement, BotComputerElementCapture, bot_computer_element_line,
    bot_computer_element_text, parse_bot_computer_element_capture,
};
pub use keystrokes::{
    BotComputerKeyError, bot_computer_chord_edits_text, bot_computer_chord_erases, bot_computer_chord_strokes,
    bot_computer_modifier_keysyms, bot_computer_text_strokes,
};
use schema::point;
pub use schema::{
    BOT_COMPUTER_ACTIONS, BOT_COMPUTER_EXPECT_MAX_CHARS, BOT_COMPUTER_INTENT_MAX_CHARS, BOT_COMPUTER_MUTATING_ACTIONS,
    BOT_COMPUTER_TEXT_MAX_CHARS, BOT_COMPUTER_WAIT_MAX_SECONDS, ParsedCall, bot_computer_intent_of,
    bot_computer_parameters_schema, bot_computer_tool_description, is_bot_computer_action, parse_bot_computer_call,
};
pub use state::{BotComputerCaptureSpace, BotComputerDriverFacts, BotComputerToolState};

/// G23: the image a capture returns to the model.
pub const BOT_COMPUTER_CAPTURE_MAX_EDGE: u32 = 1280;
pub const BOT_COMPUTER_CAPTURE_QUALITY: u8 = 70;

const BUTTON_LEFT: u8 = 1;
const BUTTON_RIGHT: u8 = 4;
const DRAG_STEPS: u32 = 12;

const NO_ELEMENT_CONTROL_CAPTURE: &str =
    "This computer has no element control, so there are no element numbers: act with coordinates of the screenshot.";
const NO_ELEMENT_CONTROL_ACTION: &str = "Element numbers need element control, which this computer doesn't have: act with coordinates of the newest capture.";

/// Tool result details (`BotComputerResultDetails`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BotComputerResultDetails {
    pub action: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub person: bool,
    pub lane: Option<&'static str>,
    pub element_count: Option<usize>,
}

/// Result of one `computer` tool call (text parts joined by newline, plus an optional image).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerToolResult {
    pub text: String,
    pub image_base64: Option<String>,
    pub image_mime: Option<String>,
    pub is_error: bool,
    pub details: BotComputerResultDetails,
}

impl ComputerToolResult {
    fn text(value: impl Into<String>, details: BotComputerResultDetails, is_error: bool) -> Self {
        Self { text: value.into(), image_base64: None, image_mime: None, is_error, details }
    }

    fn content(parts: Vec<ContentPart>, details: BotComputerResultDetails) -> Self {
        let mut texts = Vec::new();
        let mut image_base64 = None;
        let mut image_mime = None;
        for part in parts {
            match part {
                ContentPart::Text(t) => texts.push(t),
                ContentPart::Image { data, mime_type } => {
                    image_base64 = Some(data);
                    image_mime = Some(mime_type);
                }
            }
        }
        Self { text: texts.join("\n"), image_base64, image_mime, is_error: false, details }
    }
}

enum ContentPart {
    Text(String),
    Image { data: String, mime_type: String },
}

/// Why a screen could not be opened: a Bot-computer sentence meant for people, or any other failure.
#[derive(Debug, Clone)]
pub enum ScreenOpenError {
    Bot(BotComputerError),
    Other(String),
}

impl From<BotComputerError> for ScreenOpenError {
    fn from(value: BotComputerError) -> Self {
        Self::Bot(value)
    }
}

/// Host and session operations the `computer` tool uses (`BotComputerToolDependencies`).
#[async_trait]
pub trait ComputerToolHostPort: Send + Sync {
    /// Waits for the Bot's turn on its computer. `None` when turns aren't taken.
    async fn acquire_lease(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        Ok(None)
    }
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError>;
    async fn screen(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError>;
    fn running_connection(&self, bot_id: &str) -> Option<BotComputerConnection>;
    fn record_pointer(&self, bot_id: &str, pointer: BotComputerPointer);
    fn touch(&self, bot_id: &str);
    fn set_activity(&self, bot_id: &str, text: Option<&str>);
    async fn guest_driver(&self, _bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        None
    }
    /// Pauses between input events; tests pass an instant one.
    async fn sleep_ms(&self, ms: u64, cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        if ms == 0 {
            return Ok(());
        }
        let sleep = tokio::time::sleep(Duration::from_millis(ms));
        tokio::pin!(sleep);
        let cancelled = async {
            match &cancel {
                Some(token) => token.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            () = &mut sleep => Ok(()),
            () = cancelled => Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The computer action was cancelled.")),
        }
    }
}

/// A routine / unattended turn's settings (`BotComputerToolTurn`).
#[derive(Debug, Clone, Default)]
pub struct BotComputerToolTurn {
    pub routine: bool,
    pub unattended: Option<bool>,
    pub element_control: bool,
    pub give_back_budget: Option<BotComputerGiveBackBudget>,
}

/// Scale image coordinates back to framebuffer coordinates.
pub fn image_to_framebuffer(x: f64, y: f64, img_w: u32, img_h: u32, fb_w: u32, fb_h: u32) -> (u16, u16) {
    // Multiply first, as TS does: dividing first can land just under a half and round the other way.
    let scale = |at: f64, image: u32, framebuffer: u32| {
        let scaled = if image > 0 { at * f64::from(framebuffer) / f64::from(image) } else { at };
        scaled.round().clamp(0.0, f64::from(framebuffer.saturating_sub(1))) as u16
    };
    (scale(x, img_w, fb_w), scale(y, img_h, fb_h))
}

/// One step of a drag from `from` to `to`, rounded to the nearest pixel (`Math.round`).
fn drag_step(from: u16, to: u16, step: u32) -> u16 {
    let (from, to) = (f64::from(from), f64::from(to));
    (from + (to - from) * f64::from(step) / f64::from(DRAG_STEPS) + 0.5).floor() as u16
}

/// Redact any VNC password from error messages before returning to the model.
pub fn redact_vnc_password(msg: &str, password: Option<&str>) -> String {
    redact_secrets(msg, password.into_iter().filter(|p| p.len() >= 4))
}

fn redact_secrets<'a>(message: &str, secrets: impl Iterator<Item = &'a str>) -> String {
    let mut result = message.to_owned();
    for secret in secrets {
        if secret.len() >= 4 {
            result = result.replace(secret, "[hidden]");
        }
    }
    result
}

/* ───────────────────────────── tool ───────────────────────────── */

#[derive(Debug)]
enum ToolError {
    Argument(String),
    Key(BotComputerKeyError),
    Safety(ComputerUseSafetyError),
    Driver,
    DriverAction(String),
    Bot(BotComputerError),
    Screen,
    ScreenOpen,
    /// The person took the computer over during the step.
    TakenOver,
}

impl From<BotComputerError> for ToolError {
    fn from(value: BotComputerError) -> Self {
        Self::Bot(value)
    }
}

impl From<ControllerError> for ToolError {
    fn from(value: ControllerError) -> Self {
        match value {
            ControllerError::Safety(e) => Self::Safety(e),
            ControllerError::Driver(_) => Self::Driver,
            ControllerError::DriverAction { message, .. } => Self::DriverAction(message),
        }
    }
}

/// The run of the computer one call acts on, and the Bot's name for the sentences about it.
struct Run {
    owner: String,
    possessive: String,
    vm_name: String,
    key: String,
    lane: Option<Arc<dyn CuaDriverHostFactory>>,
    epoch: u64,
    details: BotComputerResultDetails,
}

/// The Bot's `computer` tool for one Bot and turn.
pub struct BotComputerTool {
    bot_id: String,
    bot_name: String,
    host: Arc<dyn ComputerToolHostPort>,
    control: BotComputerControlRegistry,
    state: Arc<BotComputerToolState>,
    reason: BotComputerStartReason,
    budget: SharedGiveBackBudget,
    call_counter: Arc<AtomicU64>,
}

fn linked_cancellation(cancel: Option<&CancelToken>) -> CancellationToken {
    let token = CancellationToken::new();
    if let Some(cancel) = cancel {
        if cancel.is_cancelled() {
            token.cancel();
        } else {
            let token_bg = token.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                cancel.cancelled().await;
                token_bg.cancel();
            });
        }
    }
    token
}

fn format_js_number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{}", value as i64)
    } else {
        let text = format!("{value}");
        text
    }
}

impl BotComputerTool {
    pub fn new(
        bot_id: impl Into<String>,
        bot_name: impl Into<String>,
        host: Arc<dyn ComputerToolHostPort>,
        control: BotComputerControlRegistry,
        state: Arc<BotComputerToolState>,
        turn: BotComputerToolTurn,
        unattended_wait_ms: Option<u64>,
    ) -> Self {
        let bot_id = bot_id.into();
        let reason = if turn.routine { BotComputerStartReason::Routine } else { BotComputerStartReason::Tool };
        let unattended = turn.unattended.unwrap_or(turn.routine);
        let budget = if unattended {
            Some(turn.give_back_budget.unwrap_or(BotComputerGiveBackBudget {
                remaining_ms: unattended_wait_ms.unwrap_or(BOT_COMPUTER_UNATTENDED_WAIT_MS),
            }))
        } else {
            None
        };
        Self {
            bot_id,
            bot_name: bot_name.into(),
            host,
            control,
            state,
            reason,
            budget: Arc::new(tokio::sync::Mutex::new(budget)),
            call_counter: Arc::new(AtomicU64::new(0)),
        }
    }

    fn owner(&self) -> String {
        if self.bot_name.is_empty() { "The Bot".to_owned() } else { self.bot_name.clone() }
    }

    async fn wait_for_give_back(
        &self,
        cancel: Option<CancelToken>,
        on_update: &Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
        details: &BotComputerResultDetails,
    ) -> Result<ComputerToolResult, BotComputerError> {
        let owner = self.owner();
        let possessive = format!("{owner}'s");
        if let Some(update) = on_update {
            update(&format!("Waiting for the person to give {possessive} computer back."));
        }
        let mut guard = self.budget.lock().await;
        let back = wait_for_bot_within(&self.control, &self.bot_id, cancel, guard.as_mut()).await?;
        if back {
            let mut d = details.clone();
            d.person = true;
            Ok(ComputerToolResult::text(BOT_COMPUTER_GIVE_BACK_NOTE, d, false))
        } else {
            let mut d = details.clone();
            d.person = true;
            Ok(ComputerToolResult::text(bot_computer_unattended_gave_up(&possessive), d, true))
        }
    }

    pub async fn execute(
        &self,
        params: &Value,
        cancel: Option<CancelToken>,
    ) -> Result<ComputerToolResult, BotComputerError> {
        self.execute_with_progress(params, cancel, None).await
    }

    /// The wait this turn has left for Give back. One unattended turn has one wait in all, so its
    /// `computer_shell` takes this budget too ([`with_give_back_budget`]).
    ///
    /// [`with_give_back_budget`]: crate::computer_shell_tool::BotComputerShellTool::with_give_back_budget
    pub fn give_back_budget(&self) -> SharedGiveBackBudget {
        Arc::clone(&self.budget)
    }

    /// [`Self::execute`] with the turn's progress callback (`AgentTool onUpdate`).
    pub async fn execute_with_progress(
        &self,
        params: &Value,
        cancel: Option<CancelToken>,
        on_update: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<ComputerToolResult, BotComputerError> {
        let call = match parse_bot_computer_call(params) {
            Ok(call) => call,
            Err(message) => {
                let action = params
                    .get("action")
                    .and_then(Value::as_str)
                    .filter(|raw| is_bot_computer_action(raw))
                    .unwrap_or("capture")
                    .to_owned();
                return Ok(ComputerToolResult::text(
                    message,
                    BotComputerResultDetails { action, ..Default::default() },
                    true,
                ));
            }
        };
        let details = BotComputerResultDetails { action: call.action.clone(), ..Default::default() };
        let owner = self.owner();
        let possessive = format!("{owner}'s");

        // While the person holds the computer nothing runs, not even a capture.
        if self.control.controller(&self.bot_id) == BotComputerController::Person {
            // Give back restarts the idle timer, as any finished call does, and so does Cancel.
            let result = self.wait_for_give_back(cancel.clone(), &on_update, &details).await;
            self.host.touch(&self.bot_id);
            return result;
        }

        let mut password: Option<String> = None;
        let mut lease: Option<ComputerLease> = None;
        let result = async {
            lease = self.host.acquire_lease(&self.bot_id, cancel.clone(), on_update.clone()).await?;
            if self.control.controller(&self.bot_id) == BotComputerController::Person {
                return Err(ToolError::TakenOver);
            }
            let combined = CombinedCancel::new(cancel.as_ref(), lease.as_ref().map(ComputerLease::signal));
            let cancel = combined.token();
            let conn = self.host.ensure_running(&self.bot_id, self.reason, cancel.clone(), on_update.clone()).await?;
            password = Some(conn.vnc.password.clone());
            let key = format!("{}\0{}\0{}", conn.vm_name, conn.vnc.port, conn.vnc.password);
            if self.state.driver_facts(&self.bot_id).is_some_and(|facts| facts.run != key) {
                self.state.set_driver_facts(&self.bot_id, None);
            }
            let lane = self.host.guest_driver(&self.bot_id).await;
            if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return Err(ToolError::Bot(BotComputerError::new(
                    BotComputerErrorCode::Cancelled,
                    "The computer action was cancelled.",
                )));
            }
            let run = Run {
                owner: owner.clone(),
                possessive: possessive.clone(),
                vm_name: conn.vm_name,
                key,
                details: BotComputerResultDetails { lane: lane.as_ref().map(|_| "driver"), ..details.clone() },
                lane,
                epoch: self.state.epoch(&self.bot_id),
            };
            let failure: Mutex<Option<ToolError>> = Mutex::new(None);
            let step = |action_cancel: CancelToken| async {
                self.run_action(&call, &run, action_cancel).await.map_err(|err| {
                    *failure.lock().unwrap() = Some(err);
                    "computer action failed".to_owned()
                })
            };
            let ran = self.control.run(&self.bot_id, cancel.clone(), step).await;
            ran.map_err(|err| match err {
                ControlRunError::TakenOver(_) => ToolError::TakenOver,
                ControlRunError::Cancelled(err) => ToolError::Bot(err),
                ControlRunError::Action(_) => failure.lock().unwrap().take().unwrap_or(ToolError::Screen),
            })
        }
        .await;
        // The turn ends here, so another Bot never waits behind one that waits for the person.
        let ended = lease.as_ref().map(ComputerLease::signal).filter(|signal| signal.ended()).cloned();
        drop(lease);
        let result = match result {
            Err(ToolError::TakenOver) => {
                self.wait_for_give_back(cancel.clone(), &on_update, &details).await.map_err(ToolError::Bot)
            }
            result => result,
        };

        let result = match result {
            Ok(mut result) => {
                if result.details.action.is_empty() {
                    result.details.action = call.action.clone();
                }
                Ok(result)
            }
            Err(err) => {
                if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                    self.host.touch(&self.bot_id);
                    return Err(BotComputerError::new(
                        BotComputerErrorCode::Cancelled,
                        "The computer action was cancelled.",
                    ));
                }
                let secrets = password.as_deref().into_iter().filter(|p| p.len() >= 4);
                if let Some(signal) = ended {
                    let reason =
                        signal.reason().unwrap_or("The Bot's computer lease ended before the action finished.");
                    self.host.touch(&self.bot_id);
                    return Ok(ComputerToolResult::text(redact_secrets(reason, secrets), details, true));
                }
                let text = match &err {
                    ToolError::Key(e) => e.0.clone(),
                    ToolError::Safety(e) => redact_secrets(&e.message, secrets),
                    ToolError::Driver => format!(
                        "Aiden couldn't reach element control in {possessive} computer. Try again, or act with coordinates."
                    ),
                    ToolError::Bot(e) => redact_secrets(&e.message, secrets),
                    ToolError::DriverAction(m) => redact_secrets(m, secrets),
                    ToolError::ScreenOpen | ToolError::Screen | ToolError::TakenOver => {
                        format!("Aiden couldn't reach {possessive} computer screen. Try again.")
                    }
                    ToolError::Argument(m) => m.clone(),
                };
                Ok(ComputerToolResult::text(text, details.clone(), true))
            }
        };
        self.host.touch(&self.bot_id);
        result
    }

    async fn run_action(
        &self,
        call: &ParsedCall,
        run: &Run,
        action_cancel: CancelToken,
    ) -> Result<ComputerToolResult, ToolError> {
        let (action, args) = (call.action.as_str(), &call.args);
        let Run { owner, possessive, details: lane_details, .. } = run;
        let details = BotComputerResultDetails { action: action.to_owned(), ..Default::default() };
        let screen =
            self.host.screen(&self.bot_id, self.reason, Some(action_cancel.clone())).await.map_err(
                |err| match err {
                    ScreenOpenError::Bot(e) => ToolError::Bot(e),
                    ScreenOpenError::Other(_) => ToolError::ScreenOpen,
                },
            )?;
        let mut pressed_keys: Vec<u32> = Vec::new();
        let mut pressed_button: u8 = 0;
        let mut pointer_at: Option<(u16, u16)> = None;
        // Whether this step may have changed what other Bots on this computer saw.
        let mut acted = false;

        let outcome: Result<ComputerToolResult, ToolError> = async {
            let record = |at: (u16, u16), space: &BotComputerCaptureSpace| {
                self.host.record_pointer(
                    &self.bot_id,
                    BotComputerPointer {
                        x: f64::from(at.0),
                        y: f64::from(at.1),
                        width: f64::from(space.framebuffer_width),
                        height: f64::from(space.framebuffer_height),
                    },
                );
            };

            if action == "capture" {
                self.host.set_activity(&self.bot_id, Some(&format!("{owner} is looking at the screen")));
                let shot = self.capture(&screen, run, action_cancel.clone()).await?;
                let description = screenshot_text(&shot, possessive);
                let mut content = vec![
                    ContentPart::Text(description),
                    ContentPart::Image {
                        data: base64::engine::general_purpose::STANDARD.encode(&shot.image),
                        mime_type: shot.mime_type.clone(),
                    },
                ];
                let mut shot_details = BotComputerResultDetails {
                    width: Some(shot.width),
                    height: Some(shot.height),
                    ..lane_details.clone()
                };
                if let Some(app) = args.get("app").and_then(Value::as_str) {
                    match self.driver_for(run) {
                        None => content.push(ContentPart::Text(NO_ELEMENT_CONTROL_CAPTURE.to_owned())),
                        Some(controller) => {
                            let (text, count) = self.capture_elements(&controller, app, run, &action_cancel).await?;
                            content.push(ContentPart::Text(text));
                            if let Some(count) = count {
                                shot_details.element_count = Some(count);
                            }
                        }
                    }
                }
                return Ok(ComputerToolResult::content(content, shot_details));
            }
            if action == "wait" || action == "verify" {
                let seconds =
                    if action == "wait" { args.get("seconds").and_then(Value::as_f64).unwrap_or(1.0) } else { 0.5 };
                let ms = (seconds * 1000.0).round().max(0.0) as u64;
                self.host.sleep_ms(ms, Some(action_cancel.clone())).await?;
                if action == "wait" && args.get("capture_after").and_then(Value::as_bool) != Some(true) {
                    return Ok(ComputerToolResult::text(
                        format!("Waited {} s.", format_js_number(seconds)),
                        details,
                        false,
                    ));
                }
                let shot = self.capture(&screen, run, action_cancel.clone()).await?;
                let mut parts = Vec::new();
                if action == "verify"
                    && let Some(expect) = args.get("expect").and_then(Value::as_str)
                {
                    parts.push(ContentPart::Text(format!("Check this screenshot for: {expect}")));
                }
                parts.push(ContentPart::Text(screenshot_text(&shot, possessive)));
                parts.push(ContentPart::Image {
                    data: base64::engine::general_purpose::STANDARD.encode(&shot.image),
                    mime_type: shot.mime_type.clone(),
                });
                return Ok(ComputerToolResult::content(
                    parts,
                    BotComputerResultDetails { width: Some(shot.width), height: Some(shot.height), ..details },
                ));
            }

            let intent = call.intent.as_deref().unwrap_or("");
            self.host.set_activity(&self.bot_id, Some(&format!("{owner} is using the computer: {intent}")));

            if let Some(element) = args.get("element").and_then(Value::as_f64) {
                let clicked = self.click_element(action, element as u32, args, run, &action_cancel).await?;
                match clicked {
                    ElementClick::Result(result) => return Ok(result),
                    ElementClick::Done(done) => {
                        if args.get("capture_after").and_then(Value::as_bool) != Some(true) {
                            return Ok(ComputerToolResult::text(done, lane_details.clone(), false));
                        }
                        self.host.sleep_ms(300, Some(action_cancel.clone())).await?;
                        let shot = self.capture(&screen, run, action_cancel.clone()).await?;
                        let parts = vec![
                            ContentPart::Text(done),
                            ContentPart::Text(screenshot_text(&shot, possessive)),
                            ContentPart::Image {
                                data: base64::engine::general_purpose::STANDARD.encode(&shot.image),
                                mime_type: shot.mime_type.clone(),
                            },
                        ];
                        return Ok(ComputerToolResult::content(
                            parts,
                            BotComputerResultDetails {
                                width: Some(shot.width),
                                height: Some(shot.height),
                                ..lane_details.clone()
                            },
                        ));
                    }
                }
            }

            settle_driver_facts(&self.state, &self.bot_id, action, args.get("keys").and_then(Value::as_str));
            let done = match action {
                "click" | "double_click" | "right_click" => {
                    let space = match capture_space(&self.state, &self.bot_id, &run.key) {
                        CaptureSpace::Space(space) => space,
                        CaptureSpace::Result(result) => return Ok(result),
                    };
                    let (px, py) = point(args.get("coordinate"), "coordinate").map_err(ToolError::Argument)?;
                    if px > f64::from(space.width) || py > f64::from(space.height) {
                        return Err(ToolError::Argument(format!(
                            "coordinate is outside the newest capture ({}×{}).",
                            space.width, space.height
                        )));
                    }
                    let at = image_to_framebuffer(
                        px,
                        py,
                        space.width,
                        space.height,
                        space.framebuffer_width,
                        space.framebuffer_height,
                    );
                    record(at, &space);
                    let button = if action == "right_click" { BUTTON_RIGHT } else { BUTTON_LEFT };
                    let modifiers = bot_computer_modifier_keysyms(args.get("modifiers").and_then(Value::as_array))
                        .map_err(ToolError::Key)?;
                    acted = true;
                    for &keysym in &modifiers {
                        self.key_event(&screen, KeyEvent { keysym, down: true }, &mut pressed_keys, &action_cancel)
                            .await?;
                    }
                    self.pointer_event(
                        &screen,
                        PointerEvent { x: at.0, y: at.1, buttons: 0 },
                        &mut pressed_button,
                        &mut pointer_at,
                        &action_cancel,
                    )
                    .await?;
                    let clicks = if action == "double_click" { 2 } else { 1 };
                    for index in 0..clicks {
                        if index > 0 {
                            self.host.sleep_ms(80, Some(action_cancel.clone())).await?;
                        }
                        self.pointer_event(
                            &screen,
                            PointerEvent { x: at.0, y: at.1, buttons: button },
                            &mut pressed_button,
                            &mut pointer_at,
                            &action_cancel,
                        )
                        .await?;
                        self.host.sleep_ms(40, Some(action_cancel.clone())).await?;
                        self.pointer_event(
                            &screen,
                            PointerEvent { x: at.0, y: at.1, buttons: 0 },
                            &mut pressed_button,
                            &mut pointer_at,
                            &action_cancel,
                        )
                        .await?;
                    }
                    for &keysym in modifiers.iter().rev() {
                        self.key_event(&screen, KeyEvent { keysym, down: false }, &mut pressed_keys, &action_cancel)
                            .await?;
                    }
                    let verb = match action {
                        "double_click" => "Double-clicked",
                        "right_click" => "Right-clicked",
                        _ => "Clicked",
                    };
                    format!("{verb} at ({}, {}).", format_js_number(px), format_js_number(py))
                }
                "drag" => {
                    let space = match capture_space(&self.state, &self.bot_id, &run.key) {
                        CaptureSpace::Space(space) => space,
                        CaptureSpace::Result(result) => return Ok(result),
                    };
                    let (fx0, fy0) =
                        point(args.get("from_coordinate"), "from_coordinate").map_err(ToolError::Argument)?;
                    let (tx, ty) = point(args.get("to_coordinate"), "to_coordinate").map_err(ToolError::Argument)?;
                    for (x, y, label) in [(fx0, fy0, "from_coordinate"), (tx, ty, "to_coordinate")] {
                        if x > f64::from(space.width) || y > f64::from(space.height) {
                            return Err(ToolError::Argument(format!(
                                "{label} is outside the newest capture ({}×{}).",
                                space.width, space.height
                            )));
                        }
                    }
                    let from = image_to_framebuffer(
                        fx0,
                        fy0,
                        space.width,
                        space.height,
                        space.framebuffer_width,
                        space.framebuffer_height,
                    );
                    let to = image_to_framebuffer(
                        tx,
                        ty,
                        space.width,
                        space.height,
                        space.framebuffer_width,
                        space.framebuffer_height,
                    );
                    let modifiers = bot_computer_modifier_keysyms(args.get("modifiers").and_then(Value::as_array))
                        .map_err(ToolError::Key)?;
                    record(from, &space);
                    acted = true;
                    for &keysym in &modifiers {
                        self.key_event(&screen, KeyEvent { keysym, down: true }, &mut pressed_keys, &action_cancel)
                            .await?;
                    }
                    self.pointer_event(
                        &screen,
                        PointerEvent { x: from.0, y: from.1, buttons: 0 },
                        &mut pressed_button,
                        &mut pointer_at,
                        &action_cancel,
                    )
                    .await?;
                    self.pointer_event(
                        &screen,
                        PointerEvent { x: from.0, y: from.1, buttons: BUTTON_LEFT },
                        &mut pressed_button,
                        &mut pointer_at,
                        &action_cancel,
                    )
                    .await?;
                    self.host.sleep_ms(60, Some(action_cancel.clone())).await?;
                    for step in 1..=DRAG_STEPS {
                        let (x, y) = (drag_step(from.0, to.0, step), drag_step(from.1, to.1, step));
                        self.pointer_event(
                            &screen,
                            PointerEvent { x, y, buttons: BUTTON_LEFT },
                            &mut pressed_button,
                            &mut pointer_at,
                            &action_cancel,
                        )
                        .await?;
                        self.host.sleep_ms(15, Some(action_cancel.clone())).await?;
                    }
                    self.host.sleep_ms(60, Some(action_cancel.clone())).await?;
                    self.pointer_event(
                        &screen,
                        PointerEvent { x: to.0, y: to.1, buttons: 0 },
                        &mut pressed_button,
                        &mut pointer_at,
                        &action_cancel,
                    )
                    .await?;
                    record(to, &space);
                    for &keysym in modifiers.iter().rev() {
                        self.key_event(&screen, KeyEvent { keysym, down: false }, &mut pressed_keys, &action_cancel)
                            .await?;
                    }
                    "Dragged.".to_owned()
                }
                "scroll" => {
                    let space = match capture_space(&self.state, &self.bot_id, &run.key) {
                        CaptureSpace::Space(space) => space,
                        CaptureSpace::Result(result) => return Ok(result),
                    };
                    let at = if args.get("coordinate").is_some_and(|v| !v.is_null()) {
                        let (px, py) = point(args.get("coordinate"), "coordinate").map_err(ToolError::Argument)?;
                        if px > f64::from(space.width) || py > f64::from(space.height) {
                            return Err(ToolError::Argument(format!(
                                "coordinate is outside the newest capture ({}×{}).",
                                space.width, space.height
                            )));
                        }
                        image_to_framebuffer(
                            px,
                            py,
                            space.width,
                            space.height,
                            space.framebuffer_width,
                            space.framebuffer_height,
                        )
                    } else {
                        ((space.framebuffer_width / 2) as u16, (space.framebuffer_height / 2) as u16)
                    };
                    record(at, &space);
                    let direction = args.get("direction").and_then(Value::as_str).unwrap_or("down");
                    let wheel: u8 = match direction {
                        "up" => 8,
                        "down" => 16,
                        "left" => 32,
                        "right" => 64,
                        _ => 16,
                    };
                    let amount = args.get("amount").and_then(Value::as_u64).unwrap_or(3).clamp(1, 50);
                    acted = true;
                    self.pointer_event(
                        &screen,
                        PointerEvent { x: at.0, y: at.1, buttons: 0 },
                        &mut pressed_button,
                        &mut pointer_at,
                        &action_cancel,
                    )
                    .await?;
                    for _ in 0..amount {
                        self.pointer_event(
                            &screen,
                            PointerEvent { x: at.0, y: at.1, buttons: wheel },
                            &mut pressed_button,
                            &mut pointer_at,
                            &action_cancel,
                        )
                        .await?;
                        self.pointer_event(
                            &screen,
                            PointerEvent { x: at.0, y: at.1, buttons: 0 },
                            &mut pressed_button,
                            &mut pointer_at,
                            &action_cancel,
                        )
                        .await?;
                        self.host.sleep_ms(30, Some(action_cancel.clone())).await?;
                    }
                    format!("Scrolled {direction} {amount} {}.", if amount == 1 { "step" } else { "steps" })
                }
                "type" => {
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    let strokes = bot_computer_text_strokes(text).map_err(ToolError::Key)?;
                    acted = true;
                    for stroke in strokes {
                        self.key_event(
                            &screen,
                            KeyEvent { keysym: stroke.keysym, down: stroke.down },
                            &mut pressed_keys,
                            &action_cancel,
                        )
                        .await?;
                        if !stroke.down {
                            self.host.sleep_ms(4, Some(action_cancel.clone())).await?;
                        }
                    }
                    let count = text.chars().count();
                    format!("Typed {count} {}.", if count == 1 { "character" } else { "characters" })
                }
                "key" => {
                    let keys = args.get("keys").and_then(Value::as_str).unwrap_or("");
                    let strokes = bot_computer_chord_strokes(keys).map_err(ToolError::Key)?;
                    acted = true;
                    for stroke in strokes {
                        self.key_event(
                            &screen,
                            KeyEvent { keysym: stroke.keysym, down: stroke.down },
                            &mut pressed_keys,
                            &action_cancel,
                        )
                        .await?;
                    }
                    format!("Pressed {}.", keys.trim())
                }
                other => return Err(ToolError::Argument(format!("Unknown computer action: {other}"))),
            };
            if args.get("capture_after").and_then(Value::as_bool) != Some(true) {
                return Ok(ComputerToolResult::text(done, details, false));
            }
            self.host.sleep_ms(300, Some(action_cancel.clone())).await?;
            let shot = self.capture(&screen, run, action_cancel.clone()).await?;
            let parts = vec![
                ContentPart::Text(done),
                ContentPart::Text(screenshot_text(&shot, possessive)),
                ContentPart::Image {
                    data: base64::engine::general_purpose::STANDARD.encode(&shot.image),
                    mime_type: shot.mime_type.clone(),
                },
            ];
            Ok(ComputerToolResult::content(
                parts,
                BotComputerResultDetails { width: Some(shot.width), height: Some(shot.height), ..details },
            ))
        }
        .await;

        // Nothing stays held in the guest after an interrupted action (best effort, without the aborted signal).
        if outcome.is_err() {
            if pressed_button != 0
                && let Some(at) = pointer_at
            {
                let _ = screen.pointer(PointerEvent { x: at.0, y: at.1, buttons: 0 }).await;
            }
            for keysym in pressed_keys.iter().rev() {
                let _ = screen.key(KeyEvent { keysym: *keysym, down: false }).await;
            }
        }
        // An interrupted step counts too: part of it may have happened.
        if acted {
            self.state.note_vm_mutation(&run.vm_name, &self.bot_id);
        }
        outcome
    }

    fn driver_for(&self, run: &Run) -> Option<Arc<ComputerUseController>> {
        let factory = run.lane.as_ref()?;
        let key = format!("{}\0{}", run.key, run.epoch);
        let bot_id = self.bot_id.clone();
        let generation = format!("bot-computer:{bot_id}:{}", uuid::Uuid::new_v4());
        Some(self.state.driver_controller(&bot_id, &key, || {
            Arc::new(ComputerUseController::new(generation, true, Arc::clone(factory)))
        }))
    }

    async fn pointer_event(
        &self,
        screen: &Arc<dyn BotComputerScreen>,
        event: PointerEvent,
        pressed_button: &mut u8,
        pointer_at: &mut Option<(u16, u16)>,
        cancel: &CancelToken,
    ) -> Result<(), ToolError> {
        screen.pointer_with_cancel(event, Some(cancel.clone())).await.map_err(|_| ToolError::Screen)?;
        *pointer_at = Some((event.x, event.y));
        *pressed_button = event.buttons;
        Ok(())
    }

    async fn key_event(
        &self,
        screen: &Arc<dyn BotComputerScreen>,
        event: KeyEvent,
        pressed_keys: &mut Vec<u32>,
        cancel: &CancelToken,
    ) -> Result<(), ToolError> {
        screen.key_with_cancel(event, Some(cancel.clone())).await.map_err(|_| ToolError::Screen)?;
        if event.down {
            if !pressed_keys.contains(&event.keysym) {
                pressed_keys.push(event.keysym);
            }
        } else {
            pressed_keys.retain(|k| *k != event.keysym);
        }
        Ok(())
    }

    async fn capture(
        &self,
        screen: &Arc<dyn BotComputerScreen>,
        run: &Run,
        cancel: CancelToken,
    ) -> Result<BotComputerCapture, ToolError> {
        let options = CaptureOptions {
            format: CaptureFormat::Jpeg,
            max_width: BOT_COMPUTER_CAPTURE_MAX_EDGE,
            quality: Some(BOT_COMPUTER_CAPTURE_QUALITY),
        };
        let mut shot =
            screen.capture_with_cancel(options, Some(cancel.clone())).await.map_err(|_| ToolError::Screen)?;
        if shot.width.max(shot.height) > BOT_COMPUTER_CAPTURE_MAX_EDGE && shot.width > 0 && shot.height > 0 {
            let max_width = ((u64::from(BOT_COMPUTER_CAPTURE_MAX_EDGE) * u64::from(shot.width))
                / u64::from(shot.height))
            .max(1) as u32;
            shot = screen
                .capture_with_cancel(CaptureOptions { max_width, ..options }, Some(cancel))
                .await
                .map_err(|_| ToolError::Screen)?;
        }
        let valid = shot.mime_type == "image/jpeg"
            && shot.width > 0
            && shot.height > 0
            && shot.width.max(shot.height) <= BOT_COMPUTER_CAPTURE_MAX_EDGE
            && shot.framebuffer_width > 0
            && shot.framebuffer_height > 0;
        if !valid {
            return Err(ToolError::Bot(BotComputerError::new(
                BotComputerErrorCode::Invalid,
                "The computer's screen sent an image Aiden can't use. Try again.",
            )));
        }
        let space = BotComputerCaptureSpace {
            width: shot.width,
            height: shot.height,
            framebuffer_width: shot.framebuffer_width,
            framebuffer_height: shot.framebuffer_height,
            epoch: run.epoch,
            run: run.key.clone(),
            stale: false,
        };
        self.state.set_capture(&self.bot_id, space);
        Ok(shot)
    }

    async fn capture_elements(
        &self,
        controller: &Arc<ComputerUseController>,
        app: &str,
        run: &Run,
        cancel: &CancelToken,
    ) -> Result<(String, Option<usize>), ToolError> {
        self.state.set_driver_facts(&self.bot_id, None);
        let call_id = format!("{}\0capture\0{}", "bot-call", self.call_counter.fetch_add(1, Ordering::SeqCst) + 1);
        let args = aiden_json::json!({
            "action": "capture",
            "mode": "ax",
            "app": app,
            "max_elements": BOT_COMPUTER_ELEMENT_LIMIT,
        });
        let token = linked_cancellation(Some(cancel));
        match controller.execute(&call_id, &args, Some(token)).await {
            Ok(result) => {
                let texts: Vec<String> = result
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        aiden_computer_use::controller::ToolContentBlock::Text { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect();
                let read = parse_bot_computer_element_capture(&texts);
                let count = Some(read.elements.len());
                let text = bot_computer_element_text(&read);
                self.state.set_driver_facts(
                    &self.bot_id,
                    Some(BotComputerDriverFacts {
                        run: run.key.clone(),
                        epoch: run.epoch,
                        app: read.app,
                        window_title: read.window_title,
                        elements: Some(read.elements),
                        focused: None,
                    }),
                );
                Ok((text, count))
            }
            Err(err) => {
                if cancel.is_cancelled() {
                    return Err(ToolError::Bot(BotComputerError::new(
                        BotComputerErrorCode::Cancelled,
                        "The computer action was cancelled.",
                    )));
                }
                if let ControllerError::Safety(safety) = err {
                    return Ok((format!("{} Act with coordinates of the screenshot meanwhile.", safety.message), None));
                }
                Ok((
                    format!(
                        "Aiden couldn't read the elements in {} computer: act with coordinates of the screenshot.",
                        run.possessive
                    ),
                    None,
                ))
            }
        }
    }

    async fn click_element(
        &self,
        action: &str,
        index: u32,
        args: &Value,
        run: &Run,
        cancel: &CancelToken,
    ) -> Result<ElementClick, ToolError> {
        let details = BotComputerResultDetails { action: action.to_owned(), ..Default::default() };
        let lane_details = &run.details;
        let Some(controller) = self.driver_for(run) else {
            return Ok(ElementClick::Result(ComputerToolResult::text(NO_ELEMENT_CONTROL_ACTION, details, true)));
        };
        let Some(facts) = self.state.driver_facts(&self.bot_id) else {
            return Ok(ElementClick::Result(ComputerToolResult::text(
                "Capture with app first: element numbers come from the newest capture with app.",
                lane_details.clone(),
                true,
            )));
        };
        let Some(elements) = &facts.elements else {
            return Ok(ElementClick::Result(ComputerToolResult::text(
                "Element numbers last until anything acts: capture with app again first.",
                lane_details.clone(),
                true,
            )));
        };
        let Some(element) = elements.get(&index) else {
            return Ok(ElementClick::Result(ComputerToolResult::text(
                format!("Element {index} isn't in the newest capture with app; capture with app again."),
                lane_details.clone(),
                true,
            )));
        };
        let mut call_args = serde_json::Map::new();
        call_args.insert("action".to_owned(), Value::String(action.to_owned()));
        call_args.insert("element".to_owned(), Value::from(index));
        // Command is Ctrl on a Linux computer.
        let mut modifiers: Vec<&str> = Vec::new();
        for modifier in args.get("modifiers").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
        {
            let modifier = if matches!(modifier, "cmd" | "command") { "ctrl" } else { modifier };
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        }
        if !modifiers.is_empty() {
            call_args.insert("modifiers".to_owned(), Value::from(modifiers));
        }
        let call_args_value = Value::Object(call_args);
        let call_id = format!("bot-call\0{action}\0{}", self.call_counter.fetch_add(1, Ordering::SeqCst) + 1);
        self.state.set_driver_facts(
            &self.bot_id,
            Some(BotComputerDriverFacts {
                run: run.key.clone(),
                epoch: run.epoch,
                app: facts.app.clone(),
                window_title: facts.window_title.clone(),
                elements: None,
                focused: None,
            }),
        );
        let aiden_args: AidenValue =
            aiden_json::to_value(&call_args_value).map_err(|e| ToolError::Argument(e.to_string()))?;
        let token = linked_cancellation(Some(cancel));
        authorize_allowed_computer_use_action(&controller, &call_id, &aiden_args, Some(token))
            .await
            .map_err(ToolError::from)?;
        let token = linked_cancellation(Some(cancel));
        let clicked = controller.execute(&call_id, &aiden_args, Some(token)).await;
        // One that failed counts too: the click may have happened.
        self.state.note_vm_mutation(&run.vm_name, &self.bot_id);
        let result = match clicked {
            Ok(result) => result,
            Err(ControllerError::Driver(_)) => {
                if cancel.is_cancelled() {
                    return Err(ToolError::Bot(BotComputerError::new(
                        BotComputerErrorCode::Cancelled,
                        "The computer action was cancelled.",
                    )));
                }
                return Ok(ElementClick::Result(ComputerToolResult::text(
                    format!(
                        "Aiden lost element control in {} computer during this step, so it may already have happened. Capture the screen and check before doing it again.",
                        run.possessive
                    ),
                    lane_details.clone(),
                    true,
                )));
            }
            Err(err) => return Err(ToolError::from(err)),
        };
        self.state.set_driver_facts(
            &self.bot_id,
            Some(BotComputerDriverFacts {
                run: run.key.clone(),
                epoch: run.epoch,
                app: facts.app.clone(),
                window_title: facts.window_title.clone(),
                elements: None,
                focused: Some(element.clone()),
            }),
        );
        let verb = match action {
            "double_click" => "Double-clicked",
            "right_click" => "Right-clicked",
            _ => "Clicked",
        };
        let noop = result.details.driver_effect.as_deref() == Some("suspected_noop");
        let mut done = format!("{verb} {}.", bot_computer_element_line(index, element));
        if noop {
            done.push_str(" Nothing seemed to change; capture to check.");
        }
        Ok(ElementClick::Done(done))
    }
}

enum ElementClick {
    Result(ComputerToolResult),
    Done(String),
}

fn screenshot_text(shot: &BotComputerCapture, possessive: &str) -> String {
    format!(
        "Screenshot of {possessive} computer, {}×{} pixels. Coordinates are pixels of this image.",
        shot.width, shot.height
    )
}

enum CaptureSpace {
    Space(BotComputerCaptureSpace),
    Result(ComputerToolResult),
}

fn capture_space(state: &BotComputerToolState, bot_id: &str, run_key: &str) -> CaptureSpace {
    let Some(space) = state.last_capture(bot_id) else {
        return CaptureSpace::Result(ComputerToolResult::text(
            "Take a capture first: coordinates are pixels of the newest capture.",
            BotComputerResultDetails::default(),
            true,
        ));
    };
    if space.run != run_key {
        return CaptureSpace::Result(ComputerToolResult::text(
            "The computer restarted since your last capture; take a fresh capture first.",
            BotComputerResultDetails::default(),
            true,
        ));
    }
    if space.epoch != state.epoch(bot_id) {
        return CaptureSpace::Result(ComputerToolResult::text(
            BOT_COMPUTER_GIVE_BACK_NOTE,
            BotComputerResultDetails { person: true, ..Default::default() },
            true,
        ));
    }
    if space.stale {
        return CaptureSpace::Result(ComputerToolResult::text(
            "Another Bot used this shared computer since your last capture; take a fresh capture first.",
            BotComputerResultDetails::default(),
            true,
        ));
    }
    CaptureSpace::Space(space)
}

fn settle_driver_facts(state: &BotComputerToolState, bot_id: &str, action: &str, keys: Option<&str>) {
    let Some(facts) = state.driver_facts(bot_id) else {
        return;
    };
    let keeps_focus =
        action == "type" || action == "scroll" || (action == "key" && keys.is_some_and(bot_computer_chord_edits_text));
    state.set_driver_facts(
        bot_id,
        Some(BotComputerDriverFacts {
            elements: None,
            focused: if keeps_focus { facts.focused.clone() } else { None },
            ..facts
        }),
    );
}

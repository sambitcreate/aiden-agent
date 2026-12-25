//! Actions that change something: `focus_app` and every mutation, one driver call per approval
//! except a repeated key press.

use aiden_json::{Object, Value};
use tokio_util::sync::CancellationToken;

use super::capture::CaptureOptions;
use super::driver_call::{acted_element, build_driver_call, schema_accepts_property};
use super::driver_result::{DriverActionOutcome, ParsedDriverResult, parse_action_result};
use super::results::{target_details, text_result};
use super::{
    ACTION_TIMEOUT_MS, ComputerUseApprovalElement, ComputerUseController, ComputerUseResultDetails,
    ComputerUseToolResult, ControllerError, ControllerLifecycleState, ToolContentBlock, WindowFacts, target_required,
};
use crate::safety::{ComputerUseBoundTarget, ComputerUseSafetyError};
use crate::state_machine::{
    KeyRepeatFailure, KeyRepeatProgress, KeyRepeatRun, KeyRepeatStop, TargetSnapshot, WindowRecord,
};

/// The most of a failed press's reason the model reads.
const PARTIAL_REPEAT_CAUSE_MAX_CHARS: usize = 1_000;

/// A finished action: the last press for a repeat.
struct Performed {
    outcome: DriverActionOutcome,
    text: String,
    completed: u32,
    stopped_early: Option<KeyRepeatStop>,
}

impl ComputerUseController {
    pub(super) async fn focus_app(
        &self,
        args: &Object,
        signal: &CancellationToken,
        approved: Option<ComputerUseBoundTarget>,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let app = args.get("app").and_then(Value::as_str);
        let resolved = self.resolve_target(app, None, None, signal).await?;
        let Some(bound) = approved else {
            return Err(ComputerUseSafetyError::new(
                "approval_expired",
                "The focus target changed after the approval prompt. Approve the exact window again.",
            )
            .into());
        };
        if resolved.pid != bound.pid || resolved.window_id != bound.window_id {
            return Err(ComputerUseSafetyError::new(
                "approval_expired",
                "The focus target changed after the approval prompt. Approve the exact window again.",
            )
            .into());
        }
        self.set_target(TargetSnapshot::bound(self.target().as_ref(), resolved.clone()));
        let mut effect = "targeted_background_window";
        let mut activated: Option<bool> = None;
        if args.get("raise_window") == Some(&Value::Bool(true)) {
            let mut bargs = Object::new();
            bargs.insert("pid", Value::from(resolved.pid as f64));
            bargs.insert("window_id", Value::from(resolved.window_id as f64));
            let res = match self.call_driver("bring_to_front", bargs, signal, ACTION_TIMEOUT_MS).await {
                Ok(r) => r,
                Err(e) => {
                    self.clear_target();
                    return Err(e);
                }
            };
            activated = res.structured.as_ref().and_then(|s| s.get("activated")).and_then(Value::as_bool);
            effect = "brought_to_front";
        }
        self.invalidate_active_target_snapshot();
        let tdetails = target_details(&resolved);
        let mut action_payload = Object::new();
        action_payload.insert("ok", Value::Bool(true));
        action_payload.insert("action", Value::from("focus_app"));
        action_payload.insert("effect", Value::from(effect));
        action_payload.insert("target", tdetails.to_json());
        if let Some(act) = activated {
            action_payload.insert("activated", Value::Bool(act));
        }
        if args.get("capture_after") == Some(&Value::Bool(true)) {
            match self.capture_after(&resolved, signal).await {
                Ok(mut cap) => {
                    let cap_val = cap.payload_json().unwrap_or(Value::Null);
                    action_payload.insert("capture", cap_val);
                    cap.details.action = "focus_app".to_owned();
                    cap.details.captured_after = Some(true);
                    if let Some(ToolContentBlock::Text { text }) = cap.content.first_mut() {
                        *text = aiden_json::to_string(&Value::Object(action_payload));
                    }
                    return Ok(cap);
                }
                Err(e) => {
                    if signal.is_cancelled() {
                        return Err(e);
                    }
                    action_payload.insert(
                        "capture_warning",
                        Value::from("The focus action completed, but the follow-up capture failed. Do not repeat the action blindly."),
                    );
                    return Ok(text_result(
                        action_payload,
                        ComputerUseResultDetails {
                            action: "focus_app".to_owned(),
                            target: Some(tdetails),
                            ..Default::default()
                        },
                        None,
                    ));
                }
            }
        }
        Ok(text_result(
            action_payload,
            ComputerUseResultDetails { action: "focus_app".to_owned(), target: Some(tdetails), ..Default::default() },
            None,
        ))
    }

    pub(super) async fn mutate(
        &self,
        args: &Object,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let target = self.target().ok_or_else(target_required)?;
        let session = self.get_session(signal).await?;
        let catalog = session.tool_catalog();
        let call = build_driver_call(args, &target, Some(&catalog))?;
        let acted = acted_element(args, &target);
        if args.get("delivery_mode").and_then(Value::as_str) == Some("foreground")
            && args.get("bring_to_front") == Some(&Value::Bool(true))
        {
            let mut bargs = Object::new();
            bargs.insert("pid", Value::from(target.window.pid as f64));
            bargs.insert("window_id", Value::from(target.window.window_id as f64));
            let _ = self.call_driver("bring_to_front", bargs, signal, ACTION_TIMEOUT_MS).await?;
        }
        let repeat = args.get("repeat").and_then(Value::as_f64).map_or(1, |n| n as u32);
        let capture_after = args.get("capture_after") == Some(&Value::Bool(true));
        let can_skip_wait = schema_accepts_property(catalog.get(&call.tool), "post_action_wait");
        let mut run = KeyRepeatRun::start(repeat)
            .map_err(|error| ComputerUseSafetyError::new("invalid_repeat", error.to_string()))?;
        let performed = loop {
            let mut step_args = call.args.clone();
            if can_skip_wait && run.skips_post_action_wait(capture_after) {
                step_args.insert("post_action_wait", Value::from("none"));
            }
            match self.perform(&call.tool, step_args, signal).await {
                Ok((outcome, text)) => match run.succeeded(&outcome.effect) {
                    KeyRepeatProgress::Running(next) => run = next,
                    KeyRepeatProgress::Completed { completed, stopped_early, .. } => {
                        break Performed { outcome, text, completed, stopped_early };
                    }
                },
                Err(error) => {
                    return Err(match run.failed() {
                        KeyRepeatFailure::BeforeInput => {
                            // invoke_menu may have opened earlier menus before it refused, so the
                            // capture no longer describes the window.
                            if call.tool == "invoke_menu" {
                                self.invalidate_active_target_snapshot();
                            }
                            error
                        }
                        KeyRepeatFailure::Partial { completed, total } => {
                            self.invalidate_active_target_snapshot();
                            if self.lifecycle_state() == ControllerLifecycleState::Ready {
                                self.record_focus(args, &target.window, acted);
                            }
                            if signal.is_cancelled() { error } else { partial_repeat_error(completed, total, &error) }
                        }
                    });
                }
            }
        };
        let Performed { outcome, text, completed, stopped_early } = performed;
        // Numbers and pixels described the window before this action: the next one needs a fresh
        // capture and a fresh approval.
        self.invalidate_active_target_snapshot();
        self.record_focus(args, &target.window, acted);
        let tdetails = target_details(&target.window);
        let action_name = args.get("action").and_then(Value::as_str).unwrap_or("").to_owned();
        let mut action_payload = Object::new();
        action_payload.insert("ok", Value::Bool(true));
        action_payload.insert("action", Value::from(action_name.as_str()));
        action_payload.insert("target", tdetails.to_json());
        if !text.is_empty() {
            let msg: String = text.chars().take(8_000).collect();
            action_payload.insert("message", Value::from(msg));
        }
        action_payload.insert("effect", Value::from(outcome.effect.as_str()));
        action_payload.insert("route", Value::from(outcome.route.as_str()));
        if let Some(dm) = &outcome.delivery_mode {
            let mut d = Object::new();
            d.insert("mode", Value::from(dm.as_str()));
            if let Some(cnt) = outcome.delivered_count {
                d.insert("delivered_count", Value::from(cnt as f64));
            }
            action_payload.insert("delivery", Value::Object(d));
        }
        if !outcome.evidence.is_empty() {
            let evs: Vec<Value> = outcome
                .evidence
                .iter()
                .map(|(k, d)| {
                    let mut o = Object::new();
                    o.insert("kind", Value::from(k.as_str()));
                    if let Some(det) = d {
                        o.insert("detail", Value::from(det.as_str()));
                    }
                    Value::Object(o)
                })
                .collect();
            action_payload.insert("evidence", Value::Array(evs));
        }
        if let Some((et, er)) = &outcome.escalation {
            let mut esc = Object::new();
            esc.insert("target", Value::from(et.as_str()));
            esc.insert("reason", Value::from(er.as_str()));
            action_payload.insert("escalation", Value::Object(esc));
        }
        if let Some(committed) = &outcome.committed {
            action_payload.insert("committed", Value::from(committed.as_str()));
        }
        if let Some(hint) = &outcome.hint {
            action_payload.insert("hint", Value::from(hint.as_str()));
        }
        if repeat > 1 {
            action_payload.insert("repeat", Value::from(repeat));
            action_payload.insert("completed", Value::from(completed));
            if let Some(stop) = stopped_early {
                let mut early = Object::new();
                early.insert("reason", Value::from(stop.as_str()));
                early.insert("after_step", Value::from(completed));
                action_payload.insert("stopped_early", Value::Object(early));
            }
        }
        if let Some(dm) = args.get("delivery_mode").and_then(Value::as_str) {
            action_payload.insert("delivery_mode", Value::from(dm));
        }

        let base_details = ComputerUseResultDetails {
            action: action_name.clone(),
            target: Some(tdetails.clone()),
            driver_effect: Some(outcome.effect.clone()),
            driver_route: Some(outcome.route.clone()),
            delivery_mode: outcome.delivery_mode.clone(),
            delivered_count: outcome.delivered_count,
            evidence: if outcome.evidence.is_empty() {
                None
            } else {
                Some(outcome.evidence.iter().map(|(k, _)| k.clone()).collect())
            },
            escalation: outcome.escalation.clone(),
            committed: outcome.committed.clone(),
            ..Default::default()
        };

        if capture_after {
            match self.capture_after(&target.window, signal).await {
                Ok(mut cap) => {
                    let cap_val = cap.payload_json().unwrap_or(Value::Null);
                    action_payload.insert("capture", cap_val);
                    if let Some(ToolContentBlock::Text { text }) = cap.content.first_mut() {
                        *text = aiden_json::to_string(&Value::Object(action_payload));
                    }
                    cap.details.action = action_name;
                    cap.details.driver_effect = base_details.driver_effect;
                    cap.details.driver_route = base_details.driver_route;
                    cap.details.delivery_mode = base_details.delivery_mode;
                    cap.details.delivered_count = base_details.delivered_count;
                    cap.details.evidence = base_details.evidence;
                    cap.details.escalation = base_details.escalation;
                    cap.details.committed = base_details.committed;
                    cap.details.captured_after = Some(true);
                    return Ok(cap);
                }
                Err(e) => {
                    if signal.is_cancelled() {
                        return Err(e);
                    }
                    action_payload.insert(
                        "capture_warning",
                        Value::from(
                            "The action completed, but the follow-up capture failed. Do not repeat the action blindly.",
                        ),
                    );
                    return Ok(text_result(action_payload, base_details, None));
                }
            }
        }
        Ok(text_result(action_payload, base_details, None))
    }

    /// One driver call of an action, with its outcome. Contract drift poisons the session.
    async fn perform(
        &self,
        tool: &str,
        args: Object,
        signal: &CancellationToken,
    ) -> Result<(DriverActionOutcome, String), ControllerError> {
        let ParsedDriverResult { text, structured, .. } =
            self.call_driver(tool, args, signal, ACTION_TIMEOUT_MS).await?;
        let outcome = parse_action_result(structured.as_ref()).map_err(|error| {
            if error.poisons_session {
                self.poison();
            }
            self.refusal_error(error)
        })?;
        Ok((outcome, text))
    }

    /// Reads the window again the way the model last looked at it.
    async fn capture_after(
        &self,
        window: &WindowRecord,
        signal: &CancellationToken,
    ) -> Result<ComputerUseToolResult, ControllerError> {
        let previous = self.target();
        let prefs = previous.as_ref().map(|target| target.prefs).unwrap_or_default();
        let options =
            CaptureOptions { max_image_dimension: prefs.max_image_dimension, previous, ..CaptureOptions::default() };
        self.capture_window(window.clone(), prefs.preferred_after_mode, 100, signal, options).await
    }

    fn record_focus(&self, args: &Object, window: &WindowRecord, acted: Option<ComputerUseApprovalElement>) {
        let mut s = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut facts = s
            .window_facts
            .as_ref()
            .filter(|f| f.pid == window.pid && f.window_id == window.window_id)
            .cloned()
            .unwrap_or(WindowFacts {
                pid: window.pid,
                window_id: window.window_id,
                focused: None,
                secure_field: false,
            });
        match args.get("action").and_then(Value::as_str).unwrap_or("") {
            "click" | "double_click" | "right_click" | "middle_click" | "set_value" => {
                facts.focused = acted;
            }
            "key" => {
                let keys = args.get("keys").and_then(Value::as_str).unwrap_or("");
                if keys.chars().count() != 1 {
                    facts.focused = None;
                }
            }
            "type" | "scroll" => {}
            _ => facts.focused = None,
        }
        s.window_facts = Some(facts);
    }
}

/// Earlier presses ran, so the failure must never read as "nothing was sent".
fn partial_repeat_error(completed: u32, total: u32, cause: &ControllerError) -> ControllerError {
    let cause: String = cause.to_string().chars().take(PARTIAL_REPEAT_CAUSE_MAX_CHARS).collect();
    ComputerUseSafetyError::new(
        "execution_unknown",
        format!("{completed} of {total} key presses already ran before cua-driver stopped, so the window may already have changed. Capture the window again and check before retrying, and never repeat blindly. ({cause})"),
    )
    .into()
}

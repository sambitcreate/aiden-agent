//! The desktop's diagnostics seam: UI errors reach the bounded local journal through one
//! function, so the raw message stays beside the event (for the crash observer) and never in it.
//!
//! The Rune port has no separate renderer process. The renderer's reporters
//! (`renderer/lib/dev-log.ts` → `diagnostics:renderer-event` in `main/handlers/diagnostics.ts`)
//! become [`App::report_ui_event`]: the report is built as the renderer would send it, parsed by
//! the same content-free parser (`parseRendererReport`), admitted by the main-owned per-document
//! rate limiter (`createRendererDiagnosticRateLimiter(60_000, 3, 60)`), and written with the
//! handler's fields. The UI error boundary is [`guarded_view`]: a view that panics is reported as
//! a `route-error` from the `router` context (TS `ErrorBoundaryView` is the router's
//! `errorComponent`) and the window shows "Something went wrong" with its reference and Try
//! again (shell.md 3.9). Crash capture from the observer (`crash-reporting.spec.ts`) is v0.3
//! (tests.md "Later milestones": `crash-reporting`).

use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use aiden_analytics::crash_capture::{CrashCapture, CrashTarget};
use aiden_analytics::diagnostic_contract::{Area, EventInput, Level, Outcome, renderer_classification};
use aiden_analytics::diagnostic_journal::{EventDetail, JournalError, JournalProfile};
use aiden_analytics::diagnostic_support::{DiagnosticModeSession, prune_expired_diagnostic_crash_dumps};
use aiden_analytics::renderer_diagnostics::{
    RendererDiagnosticRateLimiter, RendererErrorDetails, normalize_diagnostic_error_type, parse_renderer_report,
};
use aiden_json::{Object, Value};
use aiden_ui::components::button::Button;
use rune::{Cx, El, col};

use crate::app::{App, DOCUMENT_ID};

pub mod memory_breakdown;

/// `MAIN_RATE_WINDOW_MS`.
pub const MAIN_RATE_WINDOW_MS: f64 = 60_000.0;
/// `MAIN_MAX_PER_KEY`.
pub const MAIN_MAX_PER_KEY: u32 = 3;
/// `MAIN_MAX_PER_WINDOW`.
pub const MAIN_MAX_PER_WINDOW: u32 = 60;
/// The error boundary's "Try again" button key.
pub const ERROR_BOUNDARY_RETRY_KEY: &str = "error-boundary-retry";

/// A renderer/UI diagnostic kind (`RendererDiagnosticKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiErrorKind {
    GlobalError,
    UnhandledRejection,
    ReactUncaught,
    ReactCaught,
    ReactRecoverable,
    RouteError,
}

impl UiErrorKind {
    /// `RENDERER_EVENT_NAMES`.
    pub const fn event(self) -> &'static str {
        match self {
            Self::GlobalError => "renderer-global-error",
            Self::UnhandledRejection => "renderer-unhandled-rejection",
            Self::ReactUncaught => "renderer-react-uncaught",
            Self::ReactCaught => "renderer-react-caught",
            Self::ReactRecoverable => "renderer-react-recoverable",
            Self::RouteError => "renderer-route-error",
        }
    }

    /// The report's `kind` (`RENDERER_DIAGNOSTIC_KINDS`).
    pub const fn kind(self) -> &'static str {
        match self {
            Self::GlobalError => "global-error",
            Self::UnhandledRejection => "unhandled-rejection",
            Self::ReactUncaught => "react-uncaught",
            Self::ReactCaught => "react-caught",
            Self::ReactRecoverable => "react-recoverable",
            Self::RouteError => "route-error",
        }
    }

    /// The handler's `failurePhase`.
    pub const fn failure_phase(self) -> &'static str {
        match self {
            Self::GlobalError => "renderer-script",
            Self::UnhandledRejection => "renderer-promise",
            Self::RouteError => "renderer-route",
            Self::ReactUncaught | Self::ReactCaught | Self::ReactRecoverable => "renderer-react",
        }
    }

    /// The context the renderer's own reporters use for this kind.
    pub const fn default_context(self) -> UiErrorContext {
        match self {
            Self::GlobalError | Self::UnhandledRejection => UiErrorContext::Window,
            Self::RouteError => UiErrorContext::Router,
            Self::ReactUncaught | Self::ReactCaught | Self::ReactRecoverable => UiErrorContext::Root,
        }
    }
}

/// `RendererDiagnosticReport["context"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiErrorContext {
    Root,
    Router,
    Subtree,
    Window,
}

impl UiErrorContext {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Root => "root",
            Self::Router => "router",
            Self::Subtree => "subtree",
            Self::Window => "window",
        }
    }
}

/// One UI error as the renderer would report it.
#[derive(Debug, Clone)]
pub struct UiErrorReport {
    pub kind: UiErrorKind,
    /// The error's name; normalized to the closed allowlist before it is sent.
    pub error_type: String,
    pub context: UiErrorContext,
    /// A suppression summary's repeat count (1–10 000); `None` for a sample.
    pub suppressed: Option<u32>,
    /// Raw and untrusted: only the journal's observer sees it, never the record.
    pub error: Option<RendererErrorDetails>,
}

/// `{ accepted, referenceId }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiErrorReceipt {
    pub accepted: bool,
    pub reference_id: String,
}

/// The window's main-side renderer-diagnostics state: the per-document limiter and the error
/// boundary's caught fault.
#[derive(Debug)]
pub struct UiDiagnostics {
    limiter: RefCell<RendererDiagnosticRateLimiter>,
    /// The boundary's reference while it shows; `Some(None)` when forwarding is off.
    fault: RefCell<Option<Option<String>>>,
    /// Settings → About → Crash capture: off at every launch, over when the app goes.
    pub(crate) crash_capture: DiagnosticModeSession<CrashCapture>,
    /// Fault injection for the boundary's e2e: the next view render panics.
    #[doc(hidden)]
    pub fail_next_view: std::cell::Cell<bool>,
}

impl Default for UiDiagnostics {
    fn default() -> Self {
        Self {
            limiter: RefCell::new(RendererDiagnosticRateLimiter::with_limits(
                MAIN_RATE_WINDOW_MS,
                MAIN_MAX_PER_KEY,
                MAIN_MAX_PER_WINDOW,
            )),
            fault: RefCell::new(None),
            crash_capture: DiagnosticModeSession::new(),
            fail_next_view: std::cell::Cell::new(false),
        }
    }
}

impl UiDiagnostics {
    /// The boundary is showing (a view panicked and Try again was not pressed yet).
    pub fn fault_showing(&self) -> bool {
        self.fault.borrow().is_some()
    }

    /// The reference the boundary shows.
    pub fn fault_reference(&self) -> Option<String> {
        self.fault.borrow().clone().flatten()
    }

    /// Try again: render the page again (`reset`).
    pub fn reset(&self) {
        self.fault.replace(None);
    }
}

impl App {
    /// `rendererForwardingEnabled`: off with `AIDEN_DISABLE_RENDERER_DIAGNOSTICS=1`, and in
    /// production with `AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS=1`.
    pub fn renderer_diagnostics_enabled(&self) -> bool {
        let env = &self.env.env_snapshot;
        env.get("AIDEN_DISABLE_RENDERER_DIAGNOSTICS") != Some("1")
            && !(self.services.diagnostics.profile() == Some(JournalProfile::Production)
                && env.get("AIDEN_DISABLE_PRODUCTION_DIAGNOSTICS") == Some("1"))
    }

    /// `diagnostics:renderer-event`: parse the content-free report, admit it through the
    /// per-document limiter, then write the classified record with a durable reference. The
    /// journal keeps only the closed fields; the raw error rides beside the event for the
    /// observer.
    pub fn report_ui_event(&self, report: UiErrorReport) -> UiErrorReceipt {
        let reference_id = format!("RD-{}", self.env.ids.uuid());
        let mut value = Object::new();
        value.insert("kind", Value::from(report.kind.kind()));
        value.insert("errorType", Value::from(normalize_diagnostic_error_type(&report.error_type)));
        value.insert("context", Value::from(report.context.as_str()));
        value.insert("referenceId", Value::from(reference_id.as_str()));
        if let Some(count) = report.suppressed {
            value.insert("suppressed", Value::from(f64::from(count)));
        }
        if let Some(error) = &report.error {
            value.insert("error", Value::Object(error.to_value()));
        }
        let Ok(parsed) = parse_renderer_report(&Value::Object(value)) else {
            return UiErrorReceipt { accepted: false, reference_id };
        };
        let now = self.now() as f64;
        if !self.renderer_diagnostics_enabled()
            || !self.ui_diagnostics.limiter.borrow_mut().admit(DOCUMENT_ID, &parsed.report, now)
        {
            return UiErrorReceipt { accepted: false, reference_id };
        }
        let durable_reference_id = format!("RD-{}", self.env.ids.uuid());
        let error_type = parsed.report.get("errorType").and_then(Value::as_str).unwrap_or("Error").to_owned();
        let suppressed = report.suppressed.unwrap_or(0);
        let (code, outcome) = renderer_classification(&error_type, suppressed);
        let mut fields = Object::new();
        fields.insert("errorType", Value::from(error_type.as_str()));
        fields.insert("failurePhase", Value::from(report.kind.failure_phase()));
        fields.insert("rendererContext", Value::from(report.context.as_str()));
        fields.insert("referenceId", Value::from(durable_reference_id.as_str()));
        fields.insert("suppressed", Value::from(f64::from(suppressed)));
        let level = if suppressed > 0 { Level::Warn } else { Level::Error };
        let detail = parsed
            .error_details
            .map(|details| EventDetail { raw_error: Some(Arc::new(details)), during_shutdown: false });
        self.services.diagnostics.write_event_with_detail(
            EventInput::new(level, Area::Renderer, report.kind.event()).code(code).outcome(outcome).fields(fields),
            detail,
        );
        UiErrorReceipt { accepted: true, reference_id: durable_reference_id }
    }

    /// `diagnostics:mode-enable`: record crashes in the profile's Crashpad directory until the app
    /// goes, and note in the journal that it started.
    pub(crate) fn start_crash_capture(&self) -> Result<(), JournalError> {
        let dumps_path = self.paths.user_data.join("Crashpad");
        prune_expired_diagnostic_crash_dumps(&dumps_path)?;
        self.ui_diagnostics.crash_capture.enable(|| {
            CrashCapture::start(CrashTarget {
                dumps_path,
                app_version: self.env.version.clone(),
                runtime_profile: self.services.diagnostics.profile().unwrap_or(JournalProfile::Production),
            })
        })?;
        let mut fields = Object::new();
        fields.insert("uploadEnabled", Value::from(false));
        self.services.diagnostics.write_event(
            EventInput::new(Level::Warn, Area::Diagnostics, "diagnostic-mode-enabled")
                .outcome(Outcome::Started)
                .fields(fields),
        );
        Ok(())
    }

    /// A UI error with the kind's own context, as the renderer's global reporters send it.
    pub fn report_ui_error(&self, kind: UiErrorKind, error_type: &str, message: Option<&str>) -> UiErrorReceipt {
        self.report_ui_event(UiErrorReport {
            kind,
            error_type: error_type.to_owned(),
            context: kind.default_context(),
            suppressed: None,
            error: message.map(|message| RendererErrorDetails {
                name: Some(error_type.to_owned()),
                message: Some(message.to_owned()),
                stack: None,
            }),
        })
    }

    /// Flush the journal, subagent runtime diagnostics, and the health counters (a launch that is ending).
    pub fn flush_diagnostics(&self) -> bool {
        let journal = self.services.diagnostics.flush(None);
        let subagents =
            self.services.subagents_core.runtime_diagnostics.flush(Some(std::time::Duration::from_millis(1_000)));
        let health = self.services.diagnostic_health.flush(Some(std::time::Duration::from_millis(1_000)));
        journal && subagents && health
    }
}

/// The panic payload's text, for the observer only.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> Option<String> {
    payload.downcast_ref::<&str>().map(|text| (*text).to_owned()).or_else(|| payload.downcast_ref::<String>().cloned())
}

/// The app's view behind the UI error boundary (the router's `errorComponent`): a view that
/// panics is reported once and the window shows `ErrorBoundaryView` until Try again.
pub fn guarded_view(s: &App, cx: &mut Cx<App>) -> El {
    if !s.ui_diagnostics.fault_showing() {
        match catch_unwind(AssertUnwindSafe(|| {
            if s.ui_diagnostics.fail_next_view.replace(false) {
                panic!("injected view fault");
            }
            crate::view::view(s, cx)
        })) {
            Ok(page) => return page,
            Err(payload) => {
                let receipt = s.report_ui_event(UiErrorReport {
                    kind: UiErrorKind::RouteError,
                    // A Rust panic has no JS error name; the closed allowlist's generic type.
                    error_type: "Error".to_owned(),
                    context: UiErrorContext::Router,
                    suppressed: None,
                    error: panic_message(payload.as_ref()).map(|message| RendererErrorDetails {
                        name: Some("Error".to_owned()),
                        message: Some(message),
                        stack: None,
                    }),
                });
                // The renderer shows its reference whenever forwarding is on (`dev-log.ts`
                // returns null only when the policy is off).
                let shown = s.renderer_diagnostics_enabled().then_some(receipt.reference_id);
                s.ui_diagnostics.fault.replace(Some(shown));
            }
        }
    }
    error_boundary_view(s)
}

/// `ErrorBoundaryView` with its reference and Try again.
fn error_boundary_view(s: &App) -> El {
    let (p, t, m) = crate::hosts::kit(s);
    let retry = Button::new(ERROR_BOUNDARY_RETRY_KEY, "Try again")
        .reduced(m.reduced)
        .on_press(|s: &mut App, _| s.ui_diagnostics.reset())
        .build(&p, &t);
    let reference = s.ui_diagnostics.fault_reference();
    col()
        .key("app")
        .w_full()
        .h_full()
        .fill(p.window_base)
        .items_center()
        .justify_center()
        .child(aiden_ui::components::text::error_view(reference.as_deref(), retry, &p, &t))
}

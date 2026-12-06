//! The desktop's diagnostics seam: UI errors reach the bounded local journal through one
//! function, so the raw message stays beside the event (for the crash observer) and never in it.
//!
//! The Rune port has no separate renderer process; the analog of the renderer's global error and
//! rejection reporters is the UI error boundary. At v0.2 no boundary is wired yet, so the
//! `diagnostics-production` e2e port exercises this function directly; the journal itself is live
//! from launch (session-started, About → Diagnostics export/delete). Crash capture from the
//! observer (`crash-reporting.spec.ts`) is M3/v0.3.

use std::sync::Arc;

use aiden_analytics::diagnostic_contract::{Area, EventInput, Level, renderer_classification};
use aiden_analytics::diagnostic_journal::EventDetail;
use aiden_json::Value;

use crate::app::App;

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
}

impl App {
    /// `diagnostics:renderer-event` beside the raw error: the journal keeps the classified,
    /// content-free record; only the observer sees `message`.
    pub fn report_ui_error(&self, kind: UiErrorKind, error_type: &str, message: Option<&str>) {
        let (code, outcome) = renderer_classification(error_type, 0);
        let mut fields = aiden_json::Object::new();
        fields.insert("errorType", Value::from(error_type));
        let detail = message
            .map(|message| EventDetail { raw_error: Some(Arc::new(message.to_owned())), during_shutdown: false });
        self.services.diagnostics.write_event_with_detail(
            EventInput::new(Level::Error, Area::Renderer, kind.event()).code(code).outcome(outcome).fields(fields),
            detail,
        );
    }

    /// Flush the journal (a launch that is ending).
    pub fn flush_diagnostics(&self) -> bool {
        self.services.diagnostics.flush(None)
    }
}

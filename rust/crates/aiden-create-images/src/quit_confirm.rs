//! Port of `main/services/create-images/quit-confirm-core.ts`.

/// The quit prompt: what quitting does to image requests that are already on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRunQuitPrompt {
    /// Dialog title.
    pub title: &'static str,
    /// The question's headline.
    pub message: String,
    /// What quitting does.
    pub detail: &'static str,
    /// Stay open, then quit.
    pub buttons: [&'static str; 2],
    /// The button Return presses.
    pub default_id: usize,
    /// The button Escape presses.
    pub cancel_id: usize,
}

/// `imageRunQuitConfirmation`: `None` when nothing is in flight.
pub fn image_run_quit_confirmation(in_flight_requests: usize) -> Option<ImageRunQuitPrompt> {
    if in_flight_requests == 0 {
        return None;
    }
    let one = in_flight_requests == 1;
    Some(ImageRunQuitPrompt {
        title: "Image requests in progress",
        message: format!("{in_flight_requests} image request{} in progress.", if one { "" } else { "s" }),
        detail: "Quitting cancels them. Requests already sent may still be billed by the provider.",
        buttons: ["Keep Aiden Open", if one { "Quit and Cancel Request" } else { "Quit and Cancel Requests" }],
        default_id: 0,
        cancel_id: 0,
    })
}

/// `imageRunsAllowQuit`: the one quit decision every path shares (window close that quits, Cmd+Q,
/// quit with no window). `show` displays the prompt and returns the pressed button, `None` when it
/// was dismissed. True means go ahead and quit.
pub fn image_runs_allow_quit(
    in_flight_requests: usize,
    show: impl FnOnce(&ImageRunQuitPrompt) -> Option<usize>,
    already_confirmed_requests: usize,
) -> bool {
    // Requests the user already agreed to cancel need no second question. Anything beyond that
    // count started since.
    if in_flight_requests <= already_confirmed_requests {
        return true;
    }
    image_run_quit_confirmation(in_flight_requests).is_none_or(|prompt| show(&prompt) == Some(1))
}

/// `ImageQuitCoverage`: how many in-flight requests the user already agreed to cancel on a
/// last-window close, so the quit that close triggers does not ask again. It is a count, never a
/// flag: only a confirmation that covered requests counts, and a quit with more in flight than were
/// confirmed asks about the live total.
#[derive(Debug, Default)]
pub struct ImageQuitCoverage {
    covered: usize,
}

impl ImageQuitCoverage {
    /// Nothing covered.
    pub fn new() -> Self {
        Self::default()
    }

    /// The close prompt was answered "quit" (or was not needed). It covers requests only when the
    /// close quits the app.
    pub const fn record_window_close_confirmation(&mut self, close_quits_app: bool, confirmed_in_flight: usize) {
        self.covered = if close_quits_app { confirmed_in_flight } else { 0 };
    }

    /// The close or quit that was confirmed did not happen (declined, vetoed, retried): nothing
    /// stays confirmed.
    pub const fn clear(&mut self) {
        self.covered = 0;
    }

    /// The before-quit it confirmed takes the coverage; a later quit starts from nothing.
    pub const fn consume(&mut self) -> usize {
        std::mem::replace(&mut self.covered, 0)
    }
}

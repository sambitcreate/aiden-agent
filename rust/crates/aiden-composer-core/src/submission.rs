//! `renderer/lib/composer-submission.ts`: the shared send gate and the busy send mode (D9).

/// "Send behavior while busy": what Send does while a reply is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum BusySendMode {
    /// Queue the message to send after the reply.
    #[default]
    Queue,
    /// Steer: hand the text to the running reply.
    Steer,
}

impl BusySendMode {
    /// The setting value (`queue` or `steer`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queue => "queue",
            Self::Steer => "steer",
        }
    }

    /// Read the setting; anything else is `None`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queue" => Some(Self::Queue),
            "steer" => Some(Self::Steer),
            _ => None,
        }
    }
}

/// `effectiveBusySendMode`: unsupported steering falls back to queueing.
pub fn effective_busy_send_mode(mode: BusySendMode, steer_available: bool) -> BusySendMode {
    if mode == BusySendMode::Steer && !steer_available { BusySendMode::Queue } else { mode }
}

/// `ComposerSubmissionStateInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SubmissionState {
    /// The chat can accept a message.
    pub ready: bool,
    /// A reply is running.
    pub is_generating: bool,
    /// A send is in flight.
    pub sending: bool,
    /// A permission change is saving.
    pub permission_saving: bool,
    /// A git operation is running.
    pub git_operation_busy: bool,
    /// Files are being read in.
    pub attaching: bool,
}

/// `composerSubmissionAllowed`: one gate for the Send button and Enter.
pub fn composer_submission_allowed(input: SubmissionState) -> bool {
    input.ready
        && !input.is_generating
        && !input.sending
        && !input.permission_saving
        && !input.git_operation_busy
        && !input.attaching
}

//! The wire contract with the push relay Worker (`main/services/push/push-relay-contract.ts`).
//! The Worker is shared TypeScript (`services/push-relay/`); this is the sending half.

use std::fmt;

use aiden_json::{Object, Value};
use aiden_remote_proto::push::ApnsEnvironment;

/// `PushAlertKind`: what an alert is about. The relay picks fixed words by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushAlertKind {
    /// `approval`.
    Approval,
    /// `question`.
    Question,
    /// `completed`.
    Completed,
    /// `failed`.
    Failed,
    /// `bot_needs_you`.
    BotNeedsYou,
    /// `bot_handoff`.
    BotHandoff,
    /// `scheduled_run`.
    ScheduledRun,
    /// `test`.
    Test,
}

impl PushAlertKind {
    /// The wire spelling, which the sealed preview is bound to.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approval => "approval",
            Self::Question => "question",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::BotNeedsYou => "bot_needs_you",
            Self::BotHandoff => "bot_handoff",
            Self::ScheduledRun => "scheduled_run",
            Self::Test => "test",
        }
    }
}

/// `LiveActivityContentState`: a state word and times, and nothing that names a chat, a run or a
/// prompt.
///
/// ActivityKit shows these updates without running the app, so they cannot be sealed: Apple and
/// the relay read them. Keep every identifier and every word of the chat out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActivityContentState {
    /// `working`, `needs_approval`, `needs_input`, `done`, `failed` or `cancelled`.
    pub status: &'static str,
    /// Epoch seconds.
    pub started_at: i64,
    /// Epoch seconds.
    pub updated_at: i64,
    /// The last update.
    pub is_final: bool,
}

impl LiveActivityContentState {
    /// The wire object.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        out.insert("v", 1.into());
        out.insert("status", self.status.into());
        out.insert("started_at", (self.started_at as f64).into());
        out.insert("updated_at", (self.updated_at as f64).into());
        if self.is_final {
            out.insert("final", true.into());
        }
        Value::Object(out)
    }
}

/// `liveActivityPushFor`'s result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActivityUpdate {
    /// Whether the activity ends (`end`) or changes (`update`).
    pub end: bool,
    /// What it shows.
    pub content_state: LiveActivityContentState,
    /// Epoch seconds after which it looks out of date.
    pub stale_date: Option<i64>,
    /// Epoch seconds when it leaves the screen.
    pub dismissal_date: Option<i64>,
    /// `completed` or `failed`: the alert that may ride on the end.
    pub alert_kind: Option<PushAlertKind>,
}

/// Which push service carries an alert, and how urgently.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertChannel {
    /// APNs.
    Ios {
        /// Which APNs.
        environment: ApnsEnvironment,
        /// The notification category.
        category: Option<&'static str>,
        /// Breaks through Focus.
        time_sensitive: bool,
    },
    /// FCM.
    Android {
        /// Delivered while the phone dozes.
        high_priority: bool,
    },
}

/// `RelaySendRequest`.
#[derive(Clone, PartialEq, Eq)]
pub enum RelaySendRequest {
    /// An alert whose text only the phone can read.
    Alert {
        /// Device token.
        token: String,
        /// Kind.
        kind: PushAlertKind,
        /// Groups a chat's or Bot's alerts.
        thread: String,
        /// Names the preview key.
        pairing: String,
        /// The sealed preview.
        sealed: String,
        /// Channel.
        channel: AlertChannel,
    },
    /// An iOS Live Activity update.
    LiveActivity {
        /// The activity's own token.
        token: String,
        /// Which APNs.
        environment: ApnsEnvironment,
        /// The update.
        update: LiveActivityUpdate,
    },
}

impl fmt::Debug for RelaySendRequest {
    /// Device tokens are secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RelaySendRequest({})", self.kind())
    }
}

impl RelaySendRequest {
    /// `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Alert { kind, .. } => kind.as_str(),
            Self::LiveActivity { .. } => "live_activity",
        }
    }

    /// `token`.
    pub fn token(&self) -> &str {
        match self {
            Self::Alert { token, .. } | Self::LiveActivity { token, .. } => token,
        }
    }

    /// The request body.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        match self {
            Self::Alert { token, kind, thread, pairing, sealed, channel } => {
                if let AlertChannel::Ios { environment, .. } = channel {
                    out.insert("platform", "ios".into());
                    out.insert("environment", environment.as_str().into());
                } else {
                    out.insert("platform", "android".into());
                }
                out.insert("token", token.as_str().into());
                out.insert("kind", kind.as_str().into());
                out.insert("thread", thread.as_str().into());
                out.insert("pairing", pairing.as_str().into());
                out.insert("sealed", sealed.as_str().into());
                match channel {
                    AlertChannel::Ios { category, time_sensitive, .. } => {
                        if let Some(category) = category {
                            out.insert("category", (*category).into());
                        }
                        if *time_sensitive {
                            out.insert("timeSensitive", true.into());
                        }
                    }
                    AlertChannel::Android { high_priority } => {
                        out.insert("highPriority", (*high_priority).into());
                    }
                }
            }
            Self::LiveActivity { token, environment, update } => {
                out.insert("platform", "ios".into());
                out.insert("environment", environment.as_str().into());
                out.insert("token", token.as_str().into());
                out.insert("kind", "live_activity".into());
                out.insert("event", if update.end { "end" } else { "update" }.into());
                out.insert("contentState", update.content_state.to_value());
                for (key, date) in [("staleDate", update.stale_date), ("dismissalDate", update.dismissal_date)] {
                    if let Some(date) = date {
                        out.insert(key, (date as f64).into());
                    }
                }
                if let Some(kind) = update.alert_kind {
                    out.insert("alertKind", kind.as_str().into());
                }
                // Every update sent is one a person waits for (`priority: 10`).
                out.insert("priority", 10.into());
            }
        }
        Value::Object(out)
    }
}

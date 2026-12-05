//! Typed events for the v0.1 call sites (`AnalyticsEventProps<E>` in TS). An unknown event or
//! property does not compile; [`crate::validate_outgoing_event`] still re-checks every payload at
//! the transport. Every property is a closed enum, a boolean, a bounded integer or a normalised
//! id: never chats, prompts, files, paths, credentials or free text. Ids go through the
//! sanitizers in [`crate::ids`] before they reach an event.

use aiden_json::{Object, Value};

use crate::events::AnalyticsEventName;

macro_rules! str_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident = $value:literal),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* #[doc = concat!("`", $value, "`")] $variant,)*
        }

        impl $name {
            /// The registry value.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $value,)*
                }
            }
        }
    };
}

str_enum!(
    /// `app_opened.launch_kind`.
    LaunchKind { Cold = "cold", AfterUpdate = "after_update", AfterCrash = "after_crash" }
);
str_enum!(
    /// `onboarding_finished.outcome`.
    OnboardingOutcome { Completed = "completed", Deferred = "deferred" }
);
str_enum!(
    /// `chat_message_sent.thinking`.
    Thinking {
        Off = "off",
        Minimal = "minimal",
        Low = "low",
        Medium = "medium",
        High = "high",
        Xhigh = "xhigh",
        Max = "max",
        Other = "other",
    }
);
str_enum!(
    /// `chat_message_sent.origin`.
    MessageOrigin { Desktop = "desktop", Phone = "phone", Peer = "peer", Bot = "bot", Schedule = "schedule" }
);
str_enum!(
    /// `chat_message_sent.slider_stop`.
    SliderStop {
        S1 = "1",
        S2 = "2",
        S3 = "3",
        S4 = "4",
        S5 = "5",
        S6 = "6",
        S7 = "7",
        Custom = "custom",
    }
);
str_enum!(
    /// `chat_created.workspace_kind`.
    WorkspaceKind { Folder = "folder", Scratch = "scratch", Worktree = "worktree", None = "none" }
);
str_enum!(
    /// `provider_connected.auth`.
    ProviderAuth { Key = "key", Oauth = "oauth", Local = "local" }
);
str_enum!(
    /// Approval card `kind`.
    ApprovalKind {
        Command = "command",
        File = "file",
        ComputerUse = "computer_use",
        FormFill = "form_fill",
        Schedule = "schedule",
        Subagent = "subagent",
        Hook = "hook",
        Classifier = "classifier",
        Tool = "tool",
    }
);
str_enum!(
    /// Approval card `mode`.
    ApprovalMode {
        Ask = "ask",
        Auto = "auto",
        Never = "never",
        Full = "full",
        ReadOnly = "read_only",
        None = "none",
        Bot = "bot",
    }
);
str_enum!(
    /// Approval card `chat`: which chat asked.
    ApprovalChat { Workspace = "workspace", Subagent = "subagent", Bot = "bot" }
);
str_enum!(
    /// `approval_answered.scope`.
    ApprovalScope { Once = "once", Chat = "chat", Workspace = "workspace", Bot = "bot", Deny = "deny" }
);
str_enum!(
    /// `approval_mode_changed.mode`.
    ApprovalModeChoice { Ask = "ask", Auto = "auto", Never = "never", Global = "global" }
);
str_enum!(
    /// `approval_mode_changed.scope`.
    ApprovalModeScope { Global = "global", Workspace = "workspace" }
);
str_enum!(
    /// `app_crashed.kind`.
    CrashKind {
        Renderer = "renderer",
        RendererLoop = "renderer_loop",
        BrowserTab = "browser_tab",
        Gpu = "gpu",
        Utility = "utility",
        UncleanExit = "unclean_exit",
        Other = "other",
    }
);

/// An approval card's identity (`APPROVAL_CARD`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalCard {
    /// What the card asks about.
    pub kind: ApprovalKind,
    /// The approval mode in force.
    pub mode: ApprovalMode,
    /// Which chat asked.
    pub chat: ApprovalChat,
}

/// A typed analytics event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Each launch, once sending is allowed.
    AppOpened {
        /// Cold, after an update or after a crash.
        launch_kind: LaunchKind,
    },
    /// At most once per local day.
    AppActive,
    /// Setup completed or deferred.
    OnboardingFinished {
        /// Completed or deferred.
        outcome: OnboardingOutcome,
        /// A built-in provider id, otherwise `custom`.
        provider_id: Option<String>,
    },
    /// First launch on a new version.
    AppUpdated {
        /// The previous version.
        from_version: String,
        /// This version.
        to_version: String,
    },
    /// Usage data was turned off (the last event sent).
    AnalyticsDisabled,
    /// A person's message started or queued a turn.
    ChatMessageSent {
        /// A built-in provider id or `custom`.
        provider_id: String,
        /// A bundled model id or `custom`.
        model_id: String,
        /// Whether the chat is in a workspace.
        in_workspace: bool,
        /// The thinking level.
        thinking: Thinking,
        /// Where the message came from.
        origin: MessageOrigin,
        /// The Agent Slider stop (desktop, readable slider only).
        slider_stop: Option<SliderStop>,
        /// How many stops the slider has (3–7).
        slider_stop_count: Option<u8>,
    },
    /// A new chat.
    ChatCreated {
        /// The workspace kind.
        workspace_kind: WorkspaceKind,
    },
    /// A sign-in or key was saved, or a custom provider added.
    ProviderConnected {
        /// A built-in provider id or `custom`.
        provider_id: String,
        /// How it authenticates.
        auth: ProviderAuth,
    },
    /// An approval card was shown.
    ApprovalShown(ApprovalCard),
    /// A shown card was answered.
    ApprovalAnswered {
        /// The card.
        card: ApprovalCard,
        /// The answer's scope.
        scope: ApprovalScope,
    },
    /// The person chose an approval mode.
    ApprovalModeChanged {
        /// The mode.
        mode: ApprovalModeChoice,
        /// For this Mac or one workspace.
        scope: ApprovalModeScope,
    },
    /// A process died without a stack (v0.1 sends only `unclean_exit`).
    AppCrashed {
        /// What died.
        kind: CrashKind,
    },
    /// A terminal started (M2 call site; kept so the service tests track a feature event).
    TerminalOpened,
}

fn object<const N: usize>(pairs: [(&str, Value); N]) -> Object {
    pairs.into_iter().collect()
}

impl Event {
    /// The registry name.
    pub const fn name(&self) -> AnalyticsEventName {
        match self {
            Self::AppOpened { .. } => AnalyticsEventName::AppOpened,
            Self::AppActive => AnalyticsEventName::AppActive,
            Self::OnboardingFinished { .. } => AnalyticsEventName::OnboardingFinished,
            Self::AppUpdated { .. } => AnalyticsEventName::AppUpdated,
            Self::AnalyticsDisabled => AnalyticsEventName::AnalyticsDisabled,
            Self::ChatMessageSent { .. } => AnalyticsEventName::ChatMessageSent,
            Self::ChatCreated { .. } => AnalyticsEventName::ChatCreated,
            Self::ProviderConnected { .. } => AnalyticsEventName::ProviderConnected,
            Self::ApprovalShown(_) => AnalyticsEventName::ApprovalShown,
            Self::ApprovalAnswered { .. } => AnalyticsEventName::ApprovalAnswered,
            Self::ApprovalModeChanged { .. } => AnalyticsEventName::ApprovalModeChanged,
            Self::AppCrashed { .. } => AnalyticsEventName::AppCrashed,
            Self::TerminalOpened => AnalyticsEventName::TerminalOpened,
        }
    }

    /// The properties, in registry order.
    pub fn props(&self) -> Object {
        let card = |c: &ApprovalCard| {
            [("kind", c.kind.as_str().into()), ("mode", c.mode.as_str().into()), ("chat", c.chat.as_str().into())]
        };
        match self {
            Self::AppOpened { launch_kind } => object([("launch_kind", launch_kind.as_str().into())]),
            Self::AppActive | Self::AnalyticsDisabled | Self::TerminalOpened => Object::new(),
            Self::OnboardingFinished { outcome, provider_id } => {
                let mut o = object([("outcome", outcome.as_str().into())]);
                if let Some(id) = provider_id {
                    o.insert("provider_id", id.as_str().into());
                }
                o
            }
            Self::AppUpdated { from_version, to_version } => {
                object([("from_version", from_version.as_str().into()), ("to_version", to_version.as_str().into())])
            }
            Self::ChatMessageSent {
                provider_id,
                model_id,
                in_workspace,
                thinking,
                origin,
                slider_stop,
                slider_stop_count,
            } => {
                let mut o = object([
                    ("provider_id", provider_id.as_str().into()),
                    ("model_id", model_id.as_str().into()),
                    ("in_workspace", (*in_workspace).into()),
                    ("thinking", thinking.as_str().into()),
                    ("origin", origin.as_str().into()),
                ]);
                if let Some(stop) = slider_stop {
                    o.insert("slider_stop", stop.as_str().into());
                }
                if let Some(count) = slider_stop_count {
                    o.insert("slider_stop_count", Value::Number(f64::from(*count)));
                }
                o
            }
            Self::ChatCreated { workspace_kind } => object([("workspace_kind", workspace_kind.as_str().into())]),
            Self::ProviderConnected { provider_id, auth } => {
                object([("provider_id", provider_id.as_str().into()), ("auth", auth.as_str().into())])
            }
            Self::ApprovalShown(c) => object(card(c)),
            Self::ApprovalAnswered { card: c, scope } => {
                let mut o = object(card(c));
                o.insert("scope", scope.as_str().into());
                o
            }
            Self::ApprovalModeChanged { mode, scope } => {
                object([("mode", mode.as_str().into()), ("scope", scope.as_str().into())])
            }
            Self::AppCrashed { kind } => object([("kind", kind.as_str().into())]),
        }
    }
}

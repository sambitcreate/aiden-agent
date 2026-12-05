//! The closed list of product-analytics events (`main/services/analytics/analytics-events.ts`).
//!
//! Every property is an enum, a boolean, a bounded integer, a normalised id or a version string.
//! Nothing outside this registry can be sent: the core drops unknown events and properties, and
//! [`crate::validate_outgoing_event`] re-checks every payload at the transport. Renaming an event
//! or a value breaks dashboards, so treat names as stable. The registry is one table
//! ([`registry!`]) that generates [`AnalyticsEventName`] and its property specs together.

use aiden_json::{Object, Value};

/// What a property may hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PropKind {
    /// One of a closed list of strings.
    Enum(&'static [&'static str]),
    /// A boolean.
    Boolean,
    /// A safe integer in `min..=max`.
    Integer {
        /// Inclusive minimum.
        min: i64,
        /// Inclusive maximum.
        max: i64,
    },
    /// A normalised id (`^[a-z0-9][a-z0-9._:/-]{0,79}$`).
    Id,
    /// A version string (`\d{1,4}.\d{1,4}.\d{1,6}(-[0-9A-Za-z.-]{1,32})?`).
    Version,
}

/// `AnalyticsPropSpec`: a kind and whether the property may be left out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PropSpec {
    /// The value's kind.
    pub kind: PropKind,
    /// Whether the property may be absent.
    pub optional: bool,
}

impl PropSpec {
    /// The same spec, optional.
    pub const fn optional(self) -> Self {
        Self { kind: self.kind, optional: true }
    }

    /// The kind's name as the "What's sent" list shows it.
    pub const fn kind_name(&self) -> &'static str {
        match self.kind {
            PropKind::Enum(_) => "enum",
            PropKind::Boolean => "boolean",
            PropKind::Integer { .. } => "integer",
            PropKind::Id => "id",
            PropKind::Version => "version",
        }
    }
}

/// An enum property.
pub const fn enum_prop(values: &'static [&'static str]) -> PropSpec {
    PropSpec { kind: PropKind::Enum(values), optional: false }
}

/// A boolean property.
pub const BOOL: PropSpec = PropSpec { kind: PropKind::Boolean, optional: false };
/// An id property.
pub const ID: PropSpec = PropSpec { kind: PropKind::Id, optional: false };
/// A version property.
pub const VERSION: PropSpec = PropSpec { kind: PropKind::Version, optional: false };

/// An integer property.
pub const fn int_prop(min: i64, max: i64) -> PropSpec {
    PropSpec { kind: PropKind::Integer { min, max }, optional: false }
}

/// A property table: name and spec, in declaration order.
pub type PropsSpec = &'static [(&'static str, PropSpec)];

/// Count buckets shared by several events.
pub const COUNT_BUCKETS: &[&str] = &["0", "1", "2-3", "4-10", "11+"];
/// Uptime buckets of exception reports.
pub const UPTIME_BUCKETS: &[&str] = &["<1m", "1-10m", "10-60m", "1h+"];
const RUN_TRIGGERS: PropSpec =
    enum_prop(&["automatic", "manual", "catch_up", "retry", "file_change", "webhook", "watch"]);
const APPROVAL_KIND: PropSpec =
    enum_prop(&["command", "file", "computer_use", "form_fill", "schedule", "subagent", "hook", "classifier", "tool"]);
const APPROVAL_MODE: PropSpec = enum_prop(&["ask", "auto", "never", "full", "read_only", "none", "bot"]);
const APPROVAL_CHAT: PropSpec = enum_prop(&["workspace", "subagent", "bot"]);
/// `FRAMEWORK_IDS` (`renderer/shared/design-app.ts:25-38`).
pub const FRAMEWORK_IDS: &[&str] = &[
    "next",
    "react-router",
    "remix",
    "remix-3",
    "tanstack-start",
    "nuxt",
    "angular",
    "astro",
    "gatsby",
    "create-react-app",
    "tanstack-router",
    "vite",
];

macro_rules! registry {
    ($( $variant:ident = $name:literal { $( $prop:literal : $spec:expr ),* $(,)? } ),* $(,)?) => {
        /// A registry event, in `ANALYTICS_EVENTS` declaration order.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum AnalyticsEventName {
            $(
                #[doc = concat!("`", $name, "`")]
                $variant,
            )*
        }

        impl AnalyticsEventName {
            /// Every event, in registry order.
            pub const ALL: &'static [Self] = &[$(Self::$variant),*];

            /// The event's wire name.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// The event's declared properties.
            pub const fn props(self) -> PropsSpec {
                match self {
                    $(Self::$variant => {
                        const PROPS: PropsSpec = &[$(($prop, $spec)),*];
                        PROPS
                    })*
                }
            }

            /// `isAnalyticsEventName`.
            pub fn parse(name: &str) -> Option<Self> {
                match name {
                    $($name => Some(Self::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

registry! {
    // Who's using it
    AppOpened = "app_opened" { "launch_kind": enum_prop(&["cold", "after_update", "after_crash"]) },
    AppActive = "app_active" {},
    OnboardingFinished = "onboarding_finished" {
        "outcome": enum_prop(&["completed", "deferred"]),
        "provider_id": ID.optional(),
    },
    AppUpdated = "app_updated" { "from_version": VERSION, "to_version": VERSION },
    AnalyticsDisabled = "analytics_disabled" {},
    ServerStarted = "server_started" { "launch": enum_prop(&["foreground", "daemon", "service"]) },
    // Core use
    ChatMessageSent = "chat_message_sent" {
        "provider_id": ID,
        "model_id": ID,
        "in_workspace": BOOL,
        "thinking": enum_prop(&["off", "minimal", "low", "medium", "high", "xhigh", "max", "other"]),
        "origin": enum_prop(&["desktop", "phone", "peer", "bot", "schedule"]),
        "slider_stop": enum_prop(&["1", "2", "3", "4", "5", "6", "7", "custom"]).optional(),
        "slider_stop_count": int_prop(3, 7).optional(),
    },
    ChatCreated = "chat_created" { "workspace_kind": enum_prop(&["folder", "scratch", "worktree", "none"]) },
    ProviderConnected = "provider_connected" { "provider_id": ID, "auth": enum_prop(&["key", "oauth", "local"]) },
    WorkspaceAdded = "workspace_added" { "kind": enum_prop(&["folder", "scratch", "path"]) },
    // Big features
    BotCreated = "bot_created" {
        "preset_id": ID,
        "bot_count": enum_prop(COUNT_BUCKETS),
        "source": enum_prop(&["new", "template", "onboarding"]).optional(),
    },
    BotRoutineRan = "bot_routine_ran" { "trigger": RUN_TRIGGERS, "result": enum_prop(&["success", "failed"]) },
    ScheduledTaskRan = "scheduled_task_ran" {
        "trigger": RUN_TRIGGERS,
        "result": enum_prop(&["success", "silent", "failed"]),
    },
    SubagentLaunched = "subagent_launched" {
        "role": enum_prop(&["scout", "planner", "reviewer", "implementer", "other"]),
        "execution": enum_prop(&["foreground", "background"]).optional(),
    },
    SubagentManaged = "subagent_managed" {
        "action": enum_prop(&["status", "wait", "stop", "steer", "retry", "resume", "detach"]),
    },
    SkillUsed = "skill_used" { "source": enum_prop(&["builtin", "user"]), "skill_id": ID.optional() },
    ConnectorAdded = "connector_added" { "preset_id": ID, "transport": enum_prop(&["stdio", "http"]) },
    WebSearchUsed = "web_search_used" { "search_provider": ID },
    VoiceUsed = "voice_used" {
        "mode": enum_prop(&["live", "dictation", "read_aloud"]),
        "engine": enum_prop(&["local", "cloud"]),
    },
    PhonePaired = "phone_paired" {
        "transport": enum_prop(&["lan", "tailscale"]),
        "device_count": enum_prop(COUNT_BUCKETS),
    },
    McpAppConnected = "mcp_app_connected" { "access": enum_prop(&["read", "supervised"]) },
    McpChatStarted = "mcp_chat_started" { "model_choice": enum_prop(&["default", "chosen"]) },
    PeerMacPaired = "peer_mac_paired" { "method": enum_prop(&["discovery", "code", "link"]) },
    ComputerUseEnabled = "computer_use_enabled" {},
    BotComputerSetUp = "bot_computer_set_up" { "element_control": BOOL },
    TerminalOpened = "terminal_opened" {},
    GitCommit = "git_commit" {},
    WorktreeCreated = "worktree_created" {},
    DesignModeEntered = "design_mode_entered" { "source": enum_prop(&["toggle", "shortcut", "slash", "aiden"]) },
    DesignModeExited = "design_mode_exited" {},
    DesignModeDeclined = "design_mode_declined" {},
    DesignCommentsSent = "design_comments_sent" { "count_bucket": enum_prop(COUNT_BUCKETS) },
    DesignMdLinted = "design_md_linted" {
        "errors_bucket": enum_prop(COUNT_BUCKETS),
        "warnings_bucket": enum_prop(COUNT_BUCKETS),
    },
    DesignMdDrafted = "design_md_drafted" { "source": enum_prop(&["app", "mock"]) },
    DesignAppStarted = "design_app_started" {
        "framework": enum_prop(FRAMEWORK_IDS),
        "manager": enum_prop(&["npm", "pnpm", "yarn", "bun"]).optional(),
        "outcome": enum_prop(&["running", "crashed", "failed"]),
    },
    DesignAppFrameAdded = "design_app_frame_added" {
        "source": enum_prop(&["person", "aiden"]),
        "device_bucket": enum_prop(&["phone", "tablet", "laptop", "desktop"]),
    },
    DesignAppScaffolded = "design_app_scaffolded" {
        "kind": enum_prop(&["react-nonweb", "starter"]),
        "outcome": enum_prop(&["added", "declined", "failed"]),
    },
    DesignPointUsed = "design_point_used" { "action": enum_prop(&["inspect", "ask", "comment"]) },
    DesignDriftChecked = "design_drift_checked" { "count_bucket": enum_prop(COUNT_BUCKETS) },
    DesignDirectionAdopted = "design_direction_adopted" {},
    BrowserElementGrabbed = "browser_element_grabbed" {
        "kind": enum_prop(&["react", "dom"]),
        "source": enum_prop(&["toolbar", "shortcut"]),
    },
    BrowserGrabSent = "browser_grab_sent" { "count_bucket": enum_prop(COUNT_BUCKETS), "with_screenshot": BOOL },
    GoalStarted = "goal_started" { "source": enum_prop(&["slash", "menu", "proposal", "phone", "until"]) },
    GoalSettled = "goal_settled" {
        "outcome": enum_prop(&["done", "needs_you", "paused", "cleared"]),
        "rounds": enum_prop(&["1", "2-5", "6-10", "11-20", "21-49", "50"]),
    },
    FloatingChatOpened = "floating_chat_opened" { "source": enum_prop(&["hotkey", "command"]) },
    FloatingChatExpanded = "floating_chat_expanded" { "during_stream": BOOL, "was_ephemeral": BOOL },
    FloatingChatPromoted = "floating_chat_promoted" { "target": enum_prop(&["chats", "workspace"]) },
    // Approval cards
    ApprovalShown = "approval_shown" { "kind": APPROVAL_KIND, "mode": APPROVAL_MODE, "chat": APPROVAL_CHAT },
    ApprovalAnswered = "approval_answered" {
        "kind": APPROVAL_KIND,
        "mode": APPROVAL_MODE,
        "chat": APPROVAL_CHAT,
        "scope": enum_prop(&["once", "chat", "workspace", "bot", "deny"]),
    },
    ApprovalModeChanged = "approval_mode_changed" {
        "mode": enum_prop(&["ask", "auto", "never", "global"]),
        "scope": enum_prop(&["global", "workspace"]),
    },
    // Crashes without a stack (process gone, unclean exit)
    AppCrashed = "app_crashed" {
        "kind": enum_prop(&["renderer", "renderer_loop", "browser_tab", "gpu", "utility", "unclean_exit", "other"]),
        "reason": enum_prop(&[
            "clean_exit",
            "abnormal_exit",
            "killed",
            "crashed",
            "oom",
            "launch_failed",
            "integrity_failure",
            "memory_eviction",
            "other",
        ])
        .optional(),
        "exit_code": int_prop(-2_147_483_648, 4_294_967_295).optional(),
    },
}

/// The `$exception` event name.
pub const EXCEPTION_EVENT: &str = "$exception";

/// Properties carried by every `$exception` event, next to `$exception_list`.
pub const EXCEPTION_PROPERTIES: PropsSpec = &[
    ("source", enum_prop(&["main", "renderer", "server"])),
    ("level", enum_prop(&["fatal", "error"])),
    ("process_type", enum_prop(&["browser", "renderer", "utility", "server"]).optional()),
    ("origin", enum_prop(&["uncaught_exception", "unhandled_rejection", "window_error", "pending_crash"]).optional()),
    ("uptime_bucket", enum_prop(UPTIME_BUCKETS).optional()),
];

/// Attached to every event and exception.
pub const SUPER_PROPERTIES: PropsSpec = &[
    ("app_version", VERSION),
    ("platform", enum_prop(&["darwin", "linux", "win32", "other"])),
    ("arch", enum_prop(&["arm64", "x64", "other"])),
    ("os_major", int_prop(0, 999)),
    ("surface", enum_prop(&["desktop", "server"])),
    ("channel", enum_prop(&["release", "beta", "dev"])),
];

/// The spec of `key` in `specs`.
pub fn spec_of(specs: PropsSpec, key: &str) -> Option<PropSpec> {
    specs.iter().find(|(name, _)| *name == key).map(|(_, spec)| *spec)
}

/// `^[a-z0-9][a-z0-9._:/-]{0,79}$`.
pub fn is_valid_id(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some((first, rest)) = bytes.split_first() else { return false };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && rest.len() <= 79
        && rest.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-_:/".contains(b))
}

fn digits(s: &str, min: usize, max: usize) -> Option<&str> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    (min..=max).contains(&n).then(|| &s[n..])
}

/// `^\d{1,4}\.\d{1,4}\.\d{1,6}(?:-[0-9A-Za-z.-]{1,32})?$` (the registry's and consent's version).
pub fn is_valid_version(value: &str) -> bool {
    let Some(rest) = digits(value, 1, 4) else { return false };
    let Some(rest) = rest.strip_prefix('.').and_then(|r| digits(r, 1, 4)) else { return false };
    let Some(rest) = rest.strip_prefix('.').and_then(|r| digits(r, 1, 6)) else { return false };
    if rest.is_empty() {
        return true;
    }
    rest.strip_prefix('-').is_some_and(|tag| {
        (1..=32).contains(&tag.len()) && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    })
}

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// `isValidPropValue`.
pub fn is_valid_prop_value(spec: &PropSpec, value: &Value) -> bool {
    match (spec.kind, value) {
        (PropKind::Enum(values), Value::String(s)) => values.iter().any(|v| *s == **v),
        (PropKind::Boolean, Value::Bool(_)) => true,
        (PropKind::Integer { min, max }, Value::Number(n)) => {
            n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER && *n >= min as f64 && *n <= max as f64
        }
        (PropKind::Id, Value::String(s)) => is_valid_id(s.as_str()),
        (PropKind::Version, Value::String(s)) => is_valid_version(s.as_str()),
        _ => false,
    }
}

/// `pickValidProps`: only the declared properties whose values pass their spec. `None` when a
/// required property is missing or invalid, so a call-site bug drops the event instead of sending
/// a half-filled one.
pub fn pick_valid_props(specs: PropsSpec, props: Option<&Object>) -> Option<Object> {
    let mut picked = Object::new();
    for (key, spec) in specs {
        match props.and_then(|p| p.get(key)) {
            Some(value) if is_valid_prop_value(spec, value) => {
                picked.insert(*key, value.clone());
            }
            _ if spec.optional => {}
            _ => return None,
        }
    }
    Some(picked)
}

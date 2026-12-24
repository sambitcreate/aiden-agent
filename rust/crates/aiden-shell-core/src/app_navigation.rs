//! In-app navigation requested by the agent (TS `main/services/aiden-app-navigation.ts`).
//!
//! The requesting document must acknowledge its own request; invalidation, abort or a 5 s
//! timeout report `unavailable`, never success.

use std::collections::{HashSet, VecDeque};

use aiden_core::{Clock, EnvSnapshot, IdSource};
pub use aiden_shared::deep_link::{
    AIDEN_PROTOCOL_SCHEME, DEEP_LINK_CHAT_NOT_FOUND_PATH, MAX_DEEP_LINK_CHAT_ID_LENGTH, MAX_DEEP_LINK_LENGTH,
    ParsedChatDeepLink, extract_deep_link_candidate_from_argv, format_chat_deep_link, is_safe_deep_link_chat_id,
    parse_chat_deep_link, summarize_rejected_deep_link,
};

/// TS `AIDEN_APP_DESTINATIONS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AidenDestination {
    /// `appearance`.
    Appearance,
    /// `memory`.
    Memory,
    /// `limits`.
    Limits,
    /// `skills`.
    Skills,
    /// `providers`.
    Providers,
    /// `web-search`.
    WebSearch,
}

impl AidenDestination {
    /// Parse a destination name.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "appearance" => Self::Appearance,
            "memory" => Self::Memory,
            "limits" => Self::Limits,
            "skills" => Self::Skills,
            "providers" => Self::Providers,
            "web-search" => Self::WebSearch,
            _ => return None,
        })
    }

    /// TS spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Memory => "memory",
            Self::Limits => "limits",
            Self::Skills => "skills",
            Self::Providers => "providers",
            Self::WebSearch => "web-search",
        }
    }

    /// The Settings path it opens.
    #[must_use]
    pub fn path(self) -> String {
        let section = if self == Self::WebSearch { "websearch" } else { self.as_str() };
        format!("/settings?section={section}")
    }
}

/// TS `ChatGenerationOwner` (the fields navigation reads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationOwner {
    /// Window id (0 means none).
    pub id: u64,
    /// Document id (changes on reload).
    pub document_id: String,
    /// A phone or other remote owner.
    pub remote: bool,
    /// Destroyed.
    pub destroyed: bool,
}

/// TS result status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavigationStatus {
    /// `opened`.
    Opened,
    /// `blocked`.
    Blocked,
    /// `unavailable`.
    Unavailable,
}

/// TS result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavigationResult {
    /// Status.
    pub status: NavigationStatus,
    /// Destination.
    pub destination: AidenDestination,
}

/// What `open` asks the app to send (`app:navigate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigateRequest {
    /// Request id.
    pub request_id: String,
    /// Path.
    pub path: String,
}

/// The outcome of `open`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenOutcome {
    /// Settled at once.
    Done(NavigationResult),
    /// Waiting for the document; send this to it.
    Pending(NavigateRequest),
}

/// Navigation errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NavigationError {
    /// Not a destination.
    #[error("Unknown Aiden destination.")]
    UnknownDestination,
    /// More than 16 pending.
    #[error("Too many pending navigation requests.")]
    TooMany,
}

/// Navigation timeout.
pub const NAVIGATION_TIMEOUT_MS: u64 = 5_000;
/// Pending request cap.
pub const MAX_PENDING_NAVIGATIONS: usize = 16;

#[derive(Debug, Clone)]
struct Pending {
    id: String,
    owner: NavigationOwner,
    destination: AidenDestination,
    deadline_ms: u64,
}

/// TS `AidenAppNavigation`.
#[derive(Debug, Clone, Default)]
pub struct AidenAppNavigation {
    pending: Vec<Pending>,
}

fn now(clock: &dyn Clock) -> u64 {
    clock.monotonic().as_millis() as u64
}

impl AidenAppNavigation {
    /// An empty navigator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// TS `open`.
    ///
    /// # Errors
    /// An unknown destination, or too many pending requests.
    pub fn open(
        &mut self,
        destination: &str,
        owner: Option<&NavigationOwner>,
        aborted: bool,
        clock: &dyn Clock,
        ids: &dyn IdSource,
    ) -> Result<OpenOutcome, NavigationError> {
        let destination = AidenDestination::parse(destination).ok_or(NavigationError::UnknownDestination)?;
        let unavailable = OpenOutcome::Done(NavigationResult { status: NavigationStatus::Unavailable, destination });
        let Some(owner) = owner.filter(|o| !o.remote && o.id != 0 && !o.destroyed && !aborted) else {
            return Ok(unavailable);
        };
        if self.pending.len() >= MAX_PENDING_NAVIGATIONS {
            return Err(NavigationError::TooMany);
        }
        let id = ids.uuid();
        self.pending.push(Pending {
            id: id.clone(),
            owner: owner.clone(),
            destination,
            deadline_ms: now(clock) + NAVIGATION_TIMEOUT_MS,
        });
        Ok(OpenOutcome::Pending(NavigateRequest { request_id: id, path: destination.path() }))
    }

    fn finish(&mut self, index: usize, status: NavigationStatus) -> NavigationResult {
        let request = self.pending.remove(index);
        NavigationResult { status, destination: request.destination }
    }

    /// TS `acknowledge`: only the requesting live document, with `opened` or `blocked`.
    pub fn acknowledge(&mut self, id: Option<&str>, status: &str, owner: &NavigationOwner) -> Option<NavigationResult> {
        let status = match status {
            "opened" => NavigationStatus::Opened,
            "blocked" => NavigationStatus::Blocked,
            _ => return None,
        };
        let index = self.pending.iter().position(|p| Some(p.id.as_str()) == id)?;
        let request = &self.pending[index].owner;
        if request.id != owner.id || request.document_id != owner.document_id || request.destroyed || owner.destroyed {
            return None;
        }
        Some(self.finish(index, status))
    }

    /// The request could not be sent, or was aborted.
    pub fn abort(&mut self, id: &str) -> Option<NavigationResult> {
        let index = self.pending.iter().position(|p| p.id == id)?;
        Some(self.finish(index, NavigationStatus::Unavailable))
    }

    /// The owner's document was invalidated (reload, close): its requests settle `unavailable`.
    pub fn invalidate(&mut self, owner_id: u64, document_id: &str) -> Vec<NavigationResult> {
        let mut out = Vec::new();
        while let Some(index) =
            self.pending.iter().position(|p| p.owner.id == owner_id && p.owner.document_id == document_id)
        {
            out.push(self.finish(index, NavigationStatus::Unavailable));
        }
        out
    }

    /// Expire requests past their 5 s deadline.
    pub fn tick(&mut self, clock: &dyn Clock) -> Vec<NavigationResult> {
        let now = now(clock);
        let mut out = Vec::new();
        while let Some(index) = self.pending.iter().position(|p| p.deadline_ms <= now) {
            out.push(self.finish(index, NavigationStatus::Unavailable));
        }
        out
    }

    /// Pending request count.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }
}

// ---------------------------------------------------------------------------------------------
// Strict `aiden://chat/<id>` OS deep-link intake (`main/services/deep-link.ts`).

/// Explicit opt-in so unpackaged/dev and E2E runs can exercise the OS handler without taking
/// `aiden://` from an installed production Aiden Agent (`AIDEN_DEV_DEEP_LINK_PROTOCOL`).
pub const AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV: &str = "AIDEN_DEV_DEEP_LINK_PROTOCOL";

/// Default workspace ID when a persisted chat omits `workspaceId` (`persistedChatWorkspaceId`).
const DEFAULT_WORKSPACE_ID: &str = "default";
/// Reserved workspace ID for Assistant threads (`ASSISTANT_WORKSPACE_ID`).
const ASSISTANT_WORKSPACE_ID: &str = "assistant";

/// Registers the OS `aiden://` handler only for packaged builds unless a dev/E2E run opts in
/// (`shouldRegisterDeepLinkProtocol`).
#[must_use]
pub fn should_register_deep_link_protocol(is_packaged: bool, env: &EnvSnapshot) -> bool {
    is_packaged || env.get(AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV).map(str::trim) == Some("1")
}

/// Result of feeding one untrusted URL into [`DeepLinkCoordinator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkIntake {
    /// Invalid or non-allowlisted URL: log `summary` and drop with zero navigation side effects.
    Rejected {
        /// Bounded URL summary safe for warning logs.
        summary: String,
    },
    /// Well-formed `aiden://chat/<id>` queued until startup readiness.
    Queued {
        /// The validated chat ID.
        chat_id: String,
    },
    /// Well-formed `aiden://chat/<id>` ready to resolve and navigate now.
    Dispatch {
        /// The validated chat ID.
        chat_id: String,
    },
}

/// Minimal chat metadata checked before navigating to a deep-linked chat (`DeepLinkChatCandidate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepLinkChatCandidate {
    /// Chat ID.
    pub id: String,
    /// Stored `workspaceId` (`None` / empty resolves to `"default"`).
    pub workspace_id: Option<String>,
    /// True for Temporary / Floating Quick Chat conversations (`ephemeral: true`).
    pub ephemeral: bool,
    /// Present for Bot conversations (`botId`).
    pub bot_id: Option<String>,
    /// Present for feature-owned conversations such as Design Studio (`owner`).
    pub has_owner: bool,
}

impl DeepLinkChatCandidate {
    /// Ordinary saved chat in an existing workspace (not Temporary, Assistant, Bot, feature-owned,
    /// or from a removed workspace).
    #[must_use]
    pub fn is_openable(&self, live_workspace_ids: &HashSet<&str>) -> bool {
        if self.has_owner || self.bot_id.is_some() || self.ephemeral {
            return false;
        }
        let ws = self.workspace_id.as_deref().filter(|s| !s.is_empty()).unwrap_or(DEFAULT_WORKSPACE_ID);
        ws != ASSISTANT_WORKSPACE_ID && live_workspace_ids.contains(ws)
    }
}

/// Destination chosen after checking a validated deep-link chat ID against local chats and
/// workspaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLinkTarget {
    /// Open this saved ordinary chat in the main window (`/chat/<id>`).
    Chat {
        /// Chat ID.
        chat_id: String,
    },
    /// Chat is missing, deleted, Temporary, Assistant, Bot, feature-owned, or in a removed
    /// workspace (`/deep-link/chat-not-found`).
    NotFound,
}

impl DeepLinkTarget {
    /// Canonical route path for this target.
    #[must_use]
    pub fn path(&self) -> String {
        match self {
            Self::Chat { chat_id } => format!("/chat/{chat_id}"),
            Self::NotFound => DEEP_LINK_CHAT_NOT_FOUND_PATH.to_owned(),
        }
    }
}

/// Resolves a validated `chat_id` against the local regular chat list and live workspaces.
///
/// Assistant threads, Temporary chats, Bot chats, feature-owned chats, missing chats, and chats
/// from removed workspaces always resolve to [`DeepLinkTarget::NotFound`].
#[must_use]
pub fn resolve_chat_deep_link_target(
    chat_id: &str,
    regular_chats: &[DeepLinkChatCandidate],
    live_workspace_ids: &[&str],
) -> DeepLinkTarget {
    let live: HashSet<&str> = live_workspace_ids.iter().copied().collect();
    let exists = regular_chats.iter().any(|chat| chat.id == chat_id && chat.is_openable(&live));
    if exists { DeepLinkTarget::Chat { chat_id: chat_id.to_owned() } } else { DeepLinkTarget::NotFound }
}

/// Coordinates strict `aiden://chat/<id>` intake across cold-start queueing and warm-launch
/// delivery (`createDeepLinkCoordinator`).
///
/// Invalid or non-allowlisted URLs are dropped with zero navigation side effects.
#[derive(Debug, Clone, Default)]
pub struct DeepLinkCoordinator {
    ready: bool,
    pending_chat_ids: VecDeque<String>,
}

impl DeepLinkCoordinator {
    /// Creates an unready coordinator that queues valid cold-start deep links until
    /// [`Self::mark_ready_and_drain`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates `raw_url` against the strict `aiden://chat/<id>` allowlist and either rejects it,
    /// queues it (before readiness), or marks it for immediate dispatch (once ready).
    pub fn handle_incoming_url(&mut self, raw_url: &str) -> DeepLinkIntake {
        let Some(parsed) = parse_chat_deep_link(raw_url) else {
            return DeepLinkIntake::Rejected { summary: summarize_rejected_deep_link(raw_url) };
        };
        if !self.ready {
            self.pending_chat_ids.push_back(parsed.chat_id.clone());
            return DeepLinkIntake::Queued { chat_id: parsed.chat_id };
        }
        DeepLinkIntake::Dispatch { chat_id: parsed.chat_id }
    }

    /// Scans `argv` for the first `aiden:` URL candidate; returns `None` when none is present.
    pub fn handle_argv<S: AsRef<str>>(&mut self, argv: &[S]) -> Option<DeepLinkIntake> {
        let candidate = extract_deep_link_candidate_from_argv(argv)?;
        Some(self.handle_incoming_url(candidate))
    }

    /// Marks the window ready for navigation and drains all cold-start queued chat IDs in FIFO
    /// order.
    pub fn mark_ready_and_drain(&mut self) -> Vec<String> {
        self.ready = true;
        self.pending_chat_ids.drain(..).collect()
    }

    /// Whether any valid cold-start links are still waiting for readiness.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending_chat_ids.is_empty()
    }

    /// Whether [`Self::mark_ready_and_drain`] has run.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        self.ready
    }
}

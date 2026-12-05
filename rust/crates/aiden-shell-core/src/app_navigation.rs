//! In-app navigation requested by the agent (TS `main/services/aiden-app-navigation.ts`).
//!
//! The requesting document must acknowledge its own request; invalidation, abort or a 5 s
//! timeout report `unavailable`, never success.

use aiden_core::{Clock, IdSource};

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

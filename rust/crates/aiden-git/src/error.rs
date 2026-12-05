//! `GitServiceError` and its codes.

/// `GitErrorCode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GitErrorCode {
    /// The operation was cancelled.
    Aborted,
    /// Git failed (or could not run).
    CommandFailed,
    /// Conflicted.
    Conflicted,
    /// Dirty worktree.
    DirtyWorktree,
    /// Invalid input.
    InvalidInput,
    /// Invalid ref.
    InvalidRef,
    /// Not a repository.
    NotRepo,
    /// Git produced more output than allowed.
    OutputLimit,
    /// A stale snapshot.
    StaleSnapshot,
    /// Git ran past its time limit.
    Timeout,
    /// Unsupported scope.
    UnsupportedScope,
    /// Unborn branch.
    Unborn,
}

impl GitErrorCode {
    /// The TS code string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Aborted => "aborted",
            Self::CommandFailed => "command_failed",
            Self::Conflicted => "conflicted",
            Self::DirtyWorktree => "dirty_worktree",
            Self::InvalidInput => "invalid_input",
            Self::InvalidRef => "invalid_ref",
            Self::NotRepo => "not_repo",
            Self::OutputLimit => "output_limit",
            Self::StaleSnapshot => "stale_snapshot",
            Self::Timeout => "timeout",
            Self::UnsupportedScope => "unsupported_scope",
            Self::Unborn => "unborn",
        }
    }
}

/// `GitServiceError`: a code and a message that is safe to show (already redacted).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct GitError {
    /// The error code.
    pub code: GitErrorCode,
    /// The redacted, user-facing message.
    pub message: String,
}

/// The message of every cancelled operation.
pub const CANCELLED_MESSAGE: &str = "Git operation was cancelled.";

impl GitError {
    /// An error with `code` and `message`.
    pub fn new(code: GitErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// `aborted: Git operation was cancelled.`
    pub fn aborted() -> Self {
        Self::new(GitErrorCode::Aborted, CANCELLED_MESSAGE)
    }

    /// Whether this is a cancellation.
    pub fn is_aborted(&self) -> bool {
        self.code == GitErrorCode::Aborted
    }
}

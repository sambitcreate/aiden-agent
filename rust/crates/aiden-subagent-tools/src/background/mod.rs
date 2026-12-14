//! Background subagent launch plumbing: the launch input shared by the runtime, the
//! retry/resume adapters, and the foreground -> background detach bridge.

pub mod acceptance;
pub mod bridge;
pub mod detach;
pub mod foreground_retry;
pub mod launch;
pub mod retry_resume;
pub mod worktree;
pub mod worktree_control;

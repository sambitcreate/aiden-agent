//! rust-only: what happens around a managed worktree in the running app: the person's hooks set a new
//! one up, and whatever still works in one is stopped before it goes.

mod delete_stops_work;
pub(crate) mod setup_hooks;

//! Proactive Bot runtime modules: SQLite startup integrity preflight (B-30),
//! idle session compaction (B-30), and proactive routine tools/helpers (B-20).

pub mod session_compaction;
pub mod sqlite_preflight;
pub mod tools;

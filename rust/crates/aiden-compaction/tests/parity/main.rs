//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

mod bounded_tail;
mod chat_attach_workspace;
mod journal_open_together;
mod media_recovery;
mod pi_compaction_core;
mod pi_compaction_core_journal;
mod pi_journal_fork;
mod pi_legacy_session;
mod pi_session_migration;
mod pi_session_port_receipt;
mod pi_session_v4_upgrade;
mod support;

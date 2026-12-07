//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod aiden_remote_chat_summaries;
mod aiden_remote_chats;
mod aiden_remote_chats_attachments;
mod aiden_remote_durable_operation;
mod aiden_remote_lan_hostname;
mod aiden_remote_operation_contract;
mod aiden_remote_pairing;
mod aiden_remote_ports;
mod aiden_remote_revocation;
mod aiden_remote_state;
mod aiden_remote_streams;
mod chat_application_attachments;
mod support;

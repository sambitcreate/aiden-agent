//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

mod app_controls_core;
mod app_proposal_refs;
mod artifact_blobs;
mod chat_append_commit;
mod chat_application_service;
mod chat_artifacts;
mod chat_copy_contract;
mod chat_deletion_cache;
mod chat_deletion_gate;
mod chat_export;
mod chat_fork_service;
mod chat_image_actions;
mod chat_image_storage;
mod chat_metadata_update;
mod chat_read_markers;
mod chat_session_copy;
mod chat_store_core;
mod chat_title_policy;
mod chat_title_routing;
mod chat_triage;
mod chat_ui_visual_state;
mod chat_visibility;
mod chat_workspace_mutation_gate;
mod data_store_resilience;
mod display_image_artifact_store;
mod empty_chat_migration;
mod generative_ui_artifact_store;
mod image_dimensions;
mod image_placements;
<<<<<<< HEAD
mod new_chat_id;
=======
mod newer_electron_chats;
>>>>>>> claude/aiden-rust-rune-handoff-6ad7ea
mod recent_chat_cache;
mod staged_artifact_startup_recovery;
mod startup_chat_reconciliation;
mod subagent_phase3_contract;
mod support;
mod take_back;
mod use_mark_chat_read;
mod visual_snapshot_store;
mod workspace_operation_registry;

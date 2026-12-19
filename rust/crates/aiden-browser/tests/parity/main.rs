//! Ported TS parity tests for `aiden-browser`.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

mod browser_annotation_capture;
mod browser_annotation_context;
mod browser_annotation_delivery;
mod browser_annotation_editing;
mod browser_annotation_preview;
mod browser_annotation_preview_queue;
mod browser_approval;
mod browser_asset_discovery;
mod browser_background_throttling;
mod browser_chat_presentation;
mod browser_core;
mod browser_credential_boundary;
mod browser_credential_fields;
mod browser_credential_mask;
mod browser_element_grab;
mod browser_element_grab_delivery;
mod browser_external_document;
mod browser_files;
mod browser_files_browser;
mod browser_floating_layout;
mod browser_grab_sanitize;
mod browser_grab_source_map;
mod browser_grab_thumbnail;
mod browser_grab_world;
mod browser_import;
mod browser_link_routing;
mod browser_navigation_load;
mod browser_permission_policy;
mod browser_pip_feed;
mod browser_preferences;
mod browser_private_session;
mod browser_recordings;
mod browser_sign_in_origin;
mod browser_snapshot_budget;
mod browser_tools;
mod browser_ui_state;
mod engine_bot_browser;
mod engine_frames;
mod engine_google_sign_in;
mod engine_partitions;
mod engine_rpc_lifecycle;
mod generative_ui_containment;
mod generative_ui_visual_viewer;
mod visual_viewer_document;

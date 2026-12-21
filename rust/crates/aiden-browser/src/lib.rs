#![forbid(unsafe_code)]
//! Headless browser service, policies, element grab, annotations, link routing,
//! visual viewer document builder, local file preview server, cookie import,
//! credential boundary, agent browser tools, and CEF sidecar engine protocol.

pub use aiden_shared::browser_element_grab as grab;

pub mod annotation_capture;
pub mod annotation_pick;
pub mod annotation_preview;
pub mod annotation_raster;
pub mod annotations;
pub mod asset_discovery;
pub mod background_throttling;
pub mod bot_boundary;
pub mod bot_profile;
pub mod bot_workspaces;
pub mod chat_presentation;
pub mod composer_delivery;
pub mod core_helpers;
pub mod crash_recovery;
pub mod credential_boundary;
pub mod credential_fields;
pub mod design_page;
pub mod discovery;
pub mod engine;
pub mod external_document;
pub mod files;
pub mod grab_runtime;
pub mod grab_sanitize;
pub mod grab_source_map;
pub mod grab_thumbnail;
pub mod grab_world;
pub mod guest_page;
pub mod import;
pub mod link_opener;
pub mod link_routing;
pub mod navigation_events;
pub mod navigation_load;
pub mod page_actions;
pub mod pip_feed;
pub mod playwright_source;
pub mod policies;
pub mod preferences;
pub mod private_session;
pub mod recordings;
pub mod residency;
pub mod scheduling;
pub mod tools;
pub mod types;
pub mod ui_state;

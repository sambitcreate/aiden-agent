//! Headless renderer host-session, stream-translation, feed-mirror, sidebar-grouping,
//! and peer-connection presentation modules (1:1 ports of `renderer/lib/hosts/*.ts`
//! and `renderer/lib/{peer-connections,remote-approval,sidebar-remote-groups}.ts`).

pub mod chat_intent_ledger;
pub mod chat_session_control;
pub mod freeze_notice;
pub mod host_chat_adapter;
pub mod host_resources;
pub mod new_chat_targets;
pub mod peer_connections;
pub mod peer_host_feed_state;
pub mod remote_approval;
pub mod remote_attachments;
pub mod remote_chat_mapper;
pub mod remote_chat_session;
pub mod remote_composer;
pub mod remote_host_adapter;
pub mod remote_images;
pub mod remote_new_chat;
pub mod remote_queue_fence;
pub mod remote_stream_translator;
pub mod remote_turn_selection;
pub mod sidebar_remote_groups;

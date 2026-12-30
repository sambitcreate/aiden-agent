//! Peer feature crate: sidebar host chips/markers/badges/status rows,
//! `RemoteConnectionPopover`, `PeerProjectCloneDialog`, `RemoteChatView`,
//! `RemoteNewChatView`, and `PeerHostSidebarState`.
//!
//! Re-exports the headless host-session and feed modules from `aiden_peer::hosts`.

#![forbid(unsafe_code)]

pub mod host_recovery;
pub mod peer_project_clone_dialog;
pub mod remote_bots_section;
mod remote_chat_prompts;
pub mod remote_chat_view;
pub mod remote_connection_popover;
pub mod remote_fork_lineage;
pub mod remote_new_chat_pickers;
pub mod remote_new_chat_view;
pub mod sidebar_remote;
pub mod use_peer_host_sidebar;

pub use aiden_peer::hosts;
pub use peer_project_clone_dialog::{
    PEER_CLONE_DIALOG_KEY, PeerProjectCloneDialogState, PeerProjectCloneHandlers, available_clone_hosts,
    peer_project_clone_dialog, peer_project_environment_files, remote_folder_list,
};
pub use remote_chat_view::{
    REMOTE_CHAT_HEADER_KEY, REMOTE_CHAT_MESSAGES_KEY, REMOTE_CHAT_VIEW_KEY, RemoteChatHeaderFrame,
    RemoteChatViewHandlers, RemoteChatViewSnapshot, remote_chat_view, remote_chat_view_in_frame,
    remote_fork_error_message, remote_run_input_rejection,
};
pub use remote_connection_popover::{
    PopoverDeviceGroups, PopoverRemoteDevice, REMOTE_CONNECTION_CONTENT_KEY, REMOTE_CONNECTION_MANAGE_KEY,
    REMOTE_CONNECTION_TRIGGER_KEY, RemoteConnectionPopoverSnapshot, RemoteConnectionPopoverState, device_row,
    relative_seen, remote_connection_popover, remote_connection_summary, remote_device_type_label,
};
pub use remote_new_chat_view::{
    REMOTE_NEW_CHAT_VIEW_KEY, RemoteNewChatHandlers, RemoteNewChatViewSnapshot, SCRATCH_PROJECT,
    remote_new_chat_send_blocked_reason, remote_new_chat_view,
};
pub use sidebar_remote::{
    machine_badges, machine_filter_chip, remote_host_availability_label, remote_host_chip, remote_host_marker,
    remote_host_marker_label, remote_host_status_list, remote_host_status_row,
};
pub use use_peer_host_sidebar::PeerHostSidebarState;

//! Simulators and devices Rune UI feature (`aiden-feature-devices`).
//!
//! Pure Rune views + host trait + transient UI state for:
//! - Environment → Devices tab (`devices_panel`): the picker, the live viewer, its Device tools
//!   drawer and the power-feature sections
//! - Floating device mini-player (`device_mini_player`)
//! - Host diagnostics (`device_host_diagnostics`)
//! - Settings → Simulators & SSH hosts (`simulator_settings`, `simulator_ssh_hosts_section_with_host`)
//!
//! Everything that starts work goes through [`DevicesHost`]. A host that has not connected the
//! typed actions (`device_tools_connected`) gets a panel without the controls they back.

mod controls;
pub mod features;
pub mod host;
pub mod host_diagnostics;
pub mod mini_player;
pub mod panel;
mod screen;
pub mod settings;
pub mod tools_panel;

pub use features::{
    AxLabelLayout, AxOverlayStatus, ax_label_layout, ax_status_label, format_recording_elapsed,
    spoken_recording_elapsed,
};
pub use host::{
    DeviceLogUi, DeviceToolsUi, DevicesCommand, DevicesHost, DevicesUiState, DuoHoldUi, HostMaintenanceUi,
    MiniPlayerDrag, RailMenu, SettingsConfirm, SshHostEditorUi, ToolUpdateNotice, ToolsField, ToolsSelect,
    Viewer3dInput, ViewerMode, ViewerStreamStatus, finish_device_action, read_device_settings,
};
pub use host_diagnostics::{
    DEVICE_TOOL_LABEL_AGENT, DEVICE_TOOL_LABEL_HUB, device_host_diagnostics, device_host_diagnostics_view,
    device_host_updates, host_status_text, hosts_needing_attention, tool_version_summary,
};
pub use mini_player::{
    DEVICE_MINI_PLAYER_CHROME_HEIGHT, DEVICE_MINI_PLAYER_KEY, DeviceMiniPlayerRect, MiniPlayerFit, device_mini_player,
    device_mini_player_source, drag_floating_player, floating_device_kind,
};
pub use panel::{
    DEVICES_PANEL_KEY, DEVICES_SCREEN_KEY, acquire_viewer_grant, apply_event_feed_updates, device_status_label,
    devices_panel, ingest_foreground_chunk,
};
pub use settings::{
    SshHostRowState, simulator_dialogs, simulator_settings, simulator_settings_around, simulator_settings_visible,
    simulator_ssh_hosts_section_with_host, ssh_host_editor_form, ssh_install_description,
};
pub use tools_panel::{duo_fold_commands, duo_fold_icon, duo_fold_label, parse_coordinates};

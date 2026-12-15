//! Simulators and devices Rune UI feature (`aiden-feature-devices`).
//!
//! Pure Rune views + host trait + transient UI state for:
//! - Environment → Devices tab (`devices_panel`)
//! - Device tools drawer (`device_tools_drawer`)
//! - Device features drawer section (`device_features_drawer_section`)
//! - Floating device mini-player (`device_mini_player`)
//! - Host diagnostics (`device_host_diagnostics`)
//! - Settings → Simulators & SSH hosts (`simulator_settings`, `simulator_ssh_hosts_section`)

pub mod features;
pub mod host;
pub mod host_diagnostics;
pub mod mini_player;
pub mod panel;
pub mod settings;
pub mod tools_panel;

pub use features::{ax_hovered_display, ax_overlay_status_text, clamp_hover_label_x, device_features_drawer_section};
pub use host::{
    DevicesCommand, DevicesHost, DevicesUiState, HostMaintenanceUi, SshHostEditorUi, ToolUpdateNotice,
    ViewerStreamStatus,
};
pub use host_diagnostics::{device_host_diagnostics, format_tool_version_line};
pub use mini_player::{
    DEVICE_MINI_PLAYER_CHROME_HEIGHT, DEVICE_MINI_PLAYER_KEY, DeviceMiniPlayerRect, device_mini_player,
    device_mini_player_source, floating_device_kind,
};
pub use panel::{DEVICES_PANEL_KEY, DEVICES_SCREEN_KEY, devices_panel};
pub use settings::{
    SshHostRowState, simulator_settings, simulator_settings_visible, simulator_ssh_hosts_section,
    simulator_ssh_hosts_section_with_host,
};
pub use tools_panel::{DuoUiState, device_tools_drawer, half_fold_label, validate_location_coordinates};

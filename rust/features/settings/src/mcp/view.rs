//! Settings → Connectors Rune view (`renderer/components/settings/mcp-settings.tsx`,
//! `mcp-exposure-controls.tsx`, `mcp-preset-setup.tsx`, `mcp-mac-app-setup.tsx`).
//!
//! Uses only existing `aiden-theme` / `aiden-ui` tokens and shared components; no invented colors,
//! spacing, radii, shadows or motion values; no decorative outlines.

use std::collections::{BTreeMap, BTreeSet};

use aiden_mcp::catalog::{ConnectorCatalogEntry, McpPresetAuth, connector_catalog, get_connector_catalog_entry};
use aiden_mcp::dependents::McpServerDependents;
use aiden_mcp::handlers::McpPresetStateRecord;
use aiden_mcp::preset_state::{
    McpCardStatus, McpCardStatusColor, McpLiveStatusView, McpPresetStateView, mcp_connection_changed,
    mcp_dependents_summary, mcp_preset_credential_ready, mcp_server_draft_for_editor, mcp_server_editor_kind,
    mcp_server_tile_status,
};
use aiden_mcp::server::{McpServer, McpTransport};
use aiden_mcp::status_events::McpLiveStatus;
use aiden_theme::generated::{RADII, SETTINGS};
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{ChoiceCard, radio_cards, switch};
use aiden_ui::components::data::disclosure;
use aiden_ui::components::field::{Density, Focus, ListSearch, SelectSize, input, select_trigger, textarea};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, MenuEntry, MenuHandlers, MenuItem, alert_dialog,
    dialog, dialog_footer, info_hint_content, info_hint_trigger, menu,
};
use aiden_ui::components::settings::{FieldLayout, settings_card_fill};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::mcp::detail;
use crate::mcp::{
    McpAuthorizeResult, McpDisableState, McpEditorState, McpHostCall, McpPendingLaunchApproval,
    McpProviderAuthHandlers, McpRemoveState, McpSaveOptions, McpSecretFieldDraft, PresetHostingMode, PresetSetupState,
    format_test_status_toast, mcp_oauth_metadata_field, mcp_oauth_metadata_field_error, mcp_preset_icon,
    mcp_provider_auth_fields, mcp_shareable_providers, new_secret_value, provider_connection,
};
use crate::widgets::field;
use crate::{Look, SettingsHost};

pub const MCP_PAGE_KEY: &str = "settings-mcp-page";
pub const MCP_SEARCH_KEY: &str = "mcp-directory-search";
pub const MCP_ADD_CUSTOM_KEY: &str = "mcp-add-custom";
pub const MCP_MORE_ACTIONS_KEY: &str = "mcp-more-actions";
pub const MCP_EDITOR_DIALOG_KEY: &str = "mcp-editor-dialog";
pub const MCP_PRESET_DIALOG_KEY: &str = "mcp-preset-dialog";
pub const MCP_REMOVE_DIALOG_KEY: &str = "mcp-remove-dialog";
pub const MCP_DISABLE_DIALOG_KEY: &str = "mcp-disable-dialog";
pub const MCP_EDITOR_CONNECTION_KEY: &str = "mcp-editor-transport";
pub const MCP_HEADING_HINT_KEY: &str = "mcp-heading-hint";
pub const MCP_DIRECTORY_HINT_KEY: &str = "mcp-directory-hint";
pub const MCP_DIRECTORY_SHOW_ALL_KEY: &str = "mcp-directory-show-all";

/// Catalog connectors listed before "Show all", when no search or category narrows the list.
pub const DIRECTORY_SHOWN_FIRST: usize = 6;

/// `STORED_SECRET_DESCRIPTION`: secret values typed into a custom connector never stay in
/// config.json.
const STORED_SECRET_DESCRIPTION: &str = "Stored encrypted on this device, never in config.json, and never shown again.";

/// `MCP_OAUTH_REDIRECT_URI` (`aiden_mcp_oauth::urls::mcp_oauth_redirect_uri`).
pub const MCP_OAUTH_REDIRECT_URI: &str = "http://127.0.0.1:41390/callback";

/// `COMPOSIO_APPS` (`renderer/shared/connector-catalog.ts`).
pub const COMPOSIO_APPS: &[(&str, &str)] = &[
    ("gmail", "Gmail"),
    ("google-calendar", "Google Calendar"),
    ("outlook-email", "Outlook Email"),
    ("outlook-calendar", "Outlook Calendar"),
    ("slack", "Slack"),
    ("teams", "Teams"),
];

pub use aiden_mcp::catalog::{ConnectorSearchResult, alias_hint, filter_connector_catalog};

/// Distinct categories in catalog order (`CONNECTOR_CATEGORIES`).
pub fn connector_categories(entries: &[ConnectorCatalogEntry]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if seen.insert(entry.category.clone()) {
            out.push(entry.category.clone());
        }
    }
    out
}

/// DOM/Rune key for a directory card (`connector-card-<id>`).
pub fn connector_card_key(id: &str) -> String {
    format!("connector-card-{id}")
}

/// DOM/Rune key for a saved connector's tile (`connector-tile-<id>`).
pub fn connector_tile_key(id: &str) -> String {
    format!("connector-tile-{id}")
}

fn live_to_view(status: &McpLiveStatus) -> McpLiveStatusView {
    McpLiveStatusView {
        state: status.state.map(|s| s.as_str().to_owned()),
        error: status.error.clone(),
        tool_count: status.tool_count,
        needs_sign_in: status.needs_sign_in,
    }
}

fn preset_to_view(state: &McpPresetStateRecord) -> McpPresetStateView {
    McpPresetStateView {
        auth: state.preset.auth.clone(),
        configured: state.configured,
        enabled: state.enabled,
        ready: state.ready,
        needs_sign_in: state.needs_sign_in,
        error: state.error.clone(),
    }
}

pub(crate) fn badge_color(color: McpCardStatusColor) -> BadgeColor {
    match color {
        McpCardStatusColor::Green => BadgeColor::Green,
        McpCardStatusColor::Red => BadgeColor::Red,
        McpCardStatusColor::Warning => BadgeColor::Warning,
        McpCardStatusColor::Gray => BadgeColor::Gray,
    }
}

fn dependents_note_text(dependents: &McpServerDependents, consequence: &str) -> Option<String> {
    let schedules: Vec<String> = dependents.schedules.iter().map(|s| s.name.clone()).collect();
    let bots: Vec<String> = dependents.bots.iter().map(|b| b.name.clone()).collect();
    let summary = mcp_dependents_summary(&schedules, &bots)?;
    let verb = if schedules.len() + bots.len() == 1 { "uses" } else { "use" };
    Some(format!("{summary} {verb} this connector. {consequence}"))
}

fn search_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    &mut host.settings_ui_mut().mcp.search
}

fn set_search_focus(host: &mut dyn SettingsHost, on: bool) {
    host.settings_ui_mut().mcp.search_focused = on;
}

/// Resolves the live status map: host's `mcp:liveStatus` overlaid by any pushed `mcp:statusChanged`.
fn merged_live_statuses(host: &dyn SettingsHost) -> BTreeMap<String, McpLiveStatus> {
    let mut map: BTreeMap<String, McpLiveStatus> =
        host.mcp_live_status().into_iter().map(|s| (s.server_id.clone(), s)).collect();
    for (id, status) in &host.settings_ui().mcp.live_override {
        map.insert(id.clone(), status.clone());
    }
    map
}

/// Takes the custom connector editor and leaves its modal layer.
fn close_editor_dialog(host: &mut dyn SettingsHost) -> Option<McpEditorState> {
    let ui = host.settings_ui_mut();
    let mut editor = ui.mcp.editing.take()?;
    editor.dialog.close(&mut ui.layers);
    Some(editor)
}

/// Takes the preset setup dialog and leaves its modal layer.
fn close_setup_dialog(host: &mut dyn SettingsHost) -> Option<PresetSetupState> {
    let ui = host.settings_ui_mut();
    let mut setup = ui.mcp.setup.take()?;
    setup.dialog.close(&mut ui.layers);
    Some(setup)
}

/// Takes the Remove confirmation and leaves its modal layer.
fn close_remove_dialog(host: &mut dyn SettingsHost) -> Option<McpRemoveState> {
    let ui = host.settings_ui_mut();
    let mut removing = ui.mcp.removing.take()?;
    removing.dialog.close(&mut ui.layers);
    Some(removing)
}

/// Takes the Turn off confirmation and leaves its modal layer.
fn close_disable_dialog(host: &mut dyn SettingsHost) -> Option<McpDisableState> {
    let ui = host.settings_ui_mut();
    let mut disabling = ui.mcp.disabling.take()?;
    disabling.dialog.close(&mut ui.layers);
    Some(disabling)
}

fn open_custom_editor(host: &mut dyn SettingsHost, server: McpServer, is_new: bool, tx: &mut Tx) {
    let oauth_status = if !is_new && (server.oauth || server.auth_provider.is_some()) {
        Some(host.mcp_oauth_status(&server.id))
    } else {
        None
    };
    let mut state = McpEditorState::open_for(server, is_new, oauth_status);
    let ui = host.settings_ui_mut();
    state.dialog.open(&mut ui.layers, None);
    ui.mcp.editing = Some(state);
    let _ = tx;
}

/// Opens the catalog preset setup dialog (`PresetSetupDialog` / `MacAppSetupDialog`).
pub fn open_preset_setup(
    host: &mut dyn SettingsHost,
    state: McpPresetStateRecord,
    existing: Option<McpServer>,
    tx: &mut Tx,
) {
    open_preset_setup_for(host, state, existing);
    let _ = tx;
}

/// Opens the catalog preset setup dialog without requiring a view [`Tx`] (used by Bot connect
/// cards and paired-device connection requests outside Settings).
pub fn open_preset_setup_for(host: &mut dyn SettingsHost, state: McpPresetStateRecord, existing: Option<McpServer>) {
    let mac_app =
        if state.preset.transport() == "stdio" { Some(host.mcp_mac_app_status(&state.preset.id)) } else { None };
    let mut setup = PresetSetupState::open_for(state, existing, mac_app);
    let ui = host.settings_ui_mut();
    setup.dialog.open(&mut ui.layers, None);
    ui.mcp.setup = Some(setup);
}

/// Modal dialogs opened by the Connectors settings page, mounted at the Settings shell root so
/// they center against the full viewport rather than the scrolled content column.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let ui = &host.settings_ui().mcp;
    let mut out = Vec::new();
    if let Some(editor) = &ui.editing {
        out.push(custom_editor_dialog(host, editor, look));
    }
    if let Some(setup) = &ui.setup {
        out.push(preset_setup_dialog(host, setup, look));
    }
    if let Some(removing) = &ui.removing {
        out.push(remove_dialog(host, removing, look));
    }
    if let Some(disabling) = &ui.disabling {
        out.push(disable_dialog::<H>(host, disabling, look));
    }
    out
}

/// Renders the shared catalog preset setup dialog (`PresetSetupDialog`) when open outside the
/// Settings page (for Bot connect cards and paired-device connection requests).
pub fn preset_setup_overlay<H: SettingsHost + 'static>(host: &H, look: &Look) -> Option<El> {
    let setup = host.settings_ui().mcp.setup.as_ref()?;
    Some(preset_setup_dialog(host, setup, look))
}

pub(crate) fn open_server_editor(
    host: &mut dyn SettingsHost,
    server: &McpServer,
    catalog_ready: bool,
    presets: &[McpPresetStateRecord],
    tx: &mut Tx,
) {
    let preset_pairs: Vec<(String, String)> =
        presets.iter().map(|ps| (ps.server_id.clone(), ps.preset.id.clone())).collect();
    let kind = mcp_server_editor_kind(server, catalog_ready, &preset_pairs);
    if kind == "loading" {
        host.toast("Connector details are still loading.", None);
        return;
    }
    if kind == "preset"
        && let Some(ps) = presets.iter().find(|ps| ps.server_id == server.id)
    {
        open_preset_setup(host, ps.clone(), Some(server.clone()), tx);
        return;
    }
    let draft = mcp_server_draft_for_editor(server, kind);
    open_custom_editor(host, draft, false, tx);
}

pub(crate) fn open_remove_dialog(host: &mut dyn SettingsHost, server: McpServer) {
    let ui = host.settings_ui_mut();
    let mut dialog_state = aiden_ui::components::overlay::DialogState::default();
    dialog_state.open(&mut ui.layers, None);
    ui.mcp.removing = Some(McpRemoveState { server, dialog: dialog_state, busy: false, error: None });
}

pub(crate) fn toggle_server(host: &mut dyn SettingsHost, server: McpServer, enabled: bool, confirmed: bool) {
    if host.settings_ui().mcp.toggling.contains(&server.id) || host.settings_ui().mcp.saving_access.contains(&server.id)
    {
        return;
    }
    if !enabled && !confirmed {
        let dependents = host.mcp_dependents(&server.id);
        let schedules: Vec<String> = dependents.schedules.iter().map(|s| s.name.clone()).collect();
        let bots: Vec<String> = dependents.bots.iter().map(|b| b.name.clone()).collect();
        if mcp_dependents_summary(&schedules, &bots).is_some() {
            let ui = host.settings_ui_mut();
            let mut dialog_state = aiden_ui::components::overlay::DialogState::default();
            dialog_state.open(&mut ui.layers, None);
            ui.mcp.disabling = Some(McpDisableState { server, dependents, dialog: dialog_state });
            return;
        }
    }
    host.settings_ui_mut().mcp.toggling.insert(server.id.clone());
    let mut next = host
        .mcp_servers()
        .ok()
        .and_then(|list| list.into_iter().find(|s| s.id == server.id))
        .unwrap_or_else(|| server.clone());
    next.enabled = enabled;
    match host.mcp_save(&next, McpSaveOptions::default()) {
        McpHostCall::Ready(Ok(_)) => {
            host.settings_ui_mut().mcp.toggling.remove(&server.id);
        }
        McpHostCall::Ready(Err(err)) => {
            host.settings_ui_mut().mcp.toggling.remove(&server.id);
            let label = if server.name.is_empty() { "this connector" } else { &server.name };
            let verb = if enabled { "enable" } else { "disable" };
            host.toast_error(&format!("Couldn’t {verb} {label}: {err}"), None);
        }
        McpHostCall::Pending => {}
    }
}

/// Saves a model-access or tool visibility patch onto the latest stored server, holding the
/// per-connector lock across page navigation (`saveAccess`).
pub(crate) fn save_access(
    host: &mut dyn SettingsHost,
    server_id: &str,
    fallback: &McpServer,
    patch: impl FnOnce(&mut McpServer),
) {
    if host.settings_ui().mcp.saving_access.contains(server_id) || host.settings_ui().mcp.toggling.contains(server_id) {
        return;
    }
    let mut latest = host
        .mcp_servers()
        .ok()
        .and_then(|list| list.into_iter().find(|s| s.id == server_id))
        .unwrap_or_else(|| fallback.clone());
    patch(&mut latest);
    host.settings_ui_mut().mcp.saving_access.insert(server_id.to_owned());
    match host.mcp_save(&latest, McpSaveOptions::default()) {
        McpHostCall::Ready(Ok(_)) => {
            host.settings_ui_mut().mcp.saving_access.remove(server_id);
        }
        McpHostCall::Ready(Err(err)) => {
            host.settings_ui_mut().mcp.saving_access.remove(server_id);
            let label = if latest.name.is_empty() { "this connector" } else { &latest.name };
            host.toast_error(&format!("Couldn’t change model access for {label}: {err}"), None);
        }
        McpHostCall::Pending => {}
    }
}

fn tile_status_for(
    server: &McpServer,
    live: &BTreeMap<String, McpLiveStatus>,
    live_loaded: bool,
    presets: &[McpPresetStateRecord],
    catalog_ready: bool,
    approvals: &BTreeMap<String, McpPendingLaunchApproval>,
) -> Option<McpCardStatus> {
    let preset_state = if catalog_ready {
        server
            .preset_id
            .as_deref()
            .and_then(|pid| presets.iter().find(|st| st.server_id == server.id && st.preset.id == pid))
            .map(preset_to_view)
    } else {
        None
    };
    let live_view = live.get(&server.id).map(live_to_view);
    mcp_server_tile_status(
        server,
        live_view.as_ref(),
        live_loaded,
        preset_state.as_ref(),
        approvals.contains_key(&server.id),
    )
}

/// Settings → Connectors page (`McpSettings`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().mcp;

    let servers_res = host.mcp_servers();
    let presets_res = host.mcp_presets();
    let catalog_ready = servers_res.is_ok() && presets_res.is_ok();
    let list = servers_res.as_ref().ok().cloned().unwrap_or_default();
    let presets = presets_res.as_ref().ok().cloned().unwrap_or_default();
    let live = merged_live_statuses(host);
    let live_loaded = true;
    let approvals: BTreeMap<String, McpPendingLaunchApproval> =
        host.mcp_launch_approvals().into_iter().map(|a| (a.server_id.clone(), a)).collect();

    let stale_detail_id = ui
        .detail_id
        .as_deref()
        .filter(|id| servers_res.is_ok() && !list.iter().any(|s| s.id == *id))
        .map(str::to_owned);
    if let Some(detail_id) = ui.detail_id.as_deref()
        && let Some(server) = list.iter().find(|s| s.id == detail_id)
    {
        let status = tile_status_for(server, &live, live_loaded, &presets, catalog_ready, &approvals);
        return col().key(MCP_PAGE_KEY).w_full().min_w(0.0).child(detail::connector_detail(
            host,
            server,
            status.as_ref(),
            live.get(&server.id),
            approvals.get(&server.id),
            catalog_ready,
            &presets,
            look,
        ));
    }

    // Header actions: Add custom connector + More connector actions overflow menu.
    let overflow_open = ui.overflow_open;
    let resetting = ui.resetting;
    let more_btn = Button::new(MCP_MORE_ACTIONS_KEY, "")
        .aria_label("More connector actions")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(&aiden_icons::lucide::ELLIPSIS)
        .on_press(|h: &mut H, _tx| {
            h.settings_ui_mut().mcp.overflow_open = !h.settings_ui().mcp.overflow_open;
        })
        .build(p, t);

    let mut actions = row()
        .gap(4.0)
        .items_center()
        .child(
            Button::new(MCP_ADD_CUSTOM_KEY, "Add custom connector")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::PLUS)
                .on_press(|h: &mut H, tx| {
                    let seq = {
                        let mcp = &mut h.settings_ui_mut().mcp;
                        mcp.next_custom_id += 1;
                        mcp.next_custom_id
                    };
                    let fresh = McpServer {
                        id: format!("mcp-custom-{seq}"),
                        name: String::new(),
                        transport: McpTransport::Stdio,
                        enabled: true,
                        ..McpServer::default()
                    };
                    open_custom_editor(h, fresh, true, tx);
                })
                .build(p, t),
        )
        .child(more_btn);

    if overflow_open {
        let items = vec![MenuEntry::Item(
            MenuItem::new("reset-connections", if resetting { "Resetting…" } else { "Reset connections" })
                .disabled(resetting),
        )];
        let handlers: MenuHandlers<H> = MenuHandlers {
            select: std::rc::Rc::new(|h: &mut H, _id: &str, _tx: &mut Tx| {
                h.settings_ui_mut().mcp.overflow_open = false;
                h.settings_ui_mut().mcp.resetting = true;
                match h.mcp_reconnect() {
                    Ok(()) => {
                        h.toast_success(
                            "Connections reset. Enabled connectors reconnect with your next message.",
                            None,
                        );
                    }
                    Err(err) => {
                        h.toast_error(&format!("Couldn’t reset connections: {err}"), None);
                    }
                }
                h.settings_ui_mut().mcp.resetting = false;
            }),
            highlight: std::rc::Rc::new(|_h: &mut H, _row: Option<usize>| {}),
            dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
                h.settings_ui_mut().mcp.overflow_open = false;
            }),
        };
        actions =
            actions.child(menu("mcp-overflow-menu", MCP_MORE_ACTIONS_KEY, &items, Some(0), handlers, &look.m, p, t));
    }

    let heading = page_heading_with_hint(host, actions, look);
    let mut root = col().key(MCP_PAGE_KEY).w_full().min_w(0.0).gap(24.0).child(heading);
    if let Some(stale) = stale_detail_id {
        root = root.on_mount(move |h: &mut H, _tx: &mut Tx| {
            if h.settings_ui().mcp.detail_id.as_deref() == Some(stale.as_str()) {
                h.settings_ui_mut().mcp.close_detail();
            }
        });
    }

    // Load errors callouts.
    if let Err(err) = &servers_res {
        root = root.child(load_error_callout::<H>("your connectors", err, "servers", look));
    }
    if let Err(err) = &presets_res {
        root = root.child(load_error_callout::<H>("connector details", err, "presets", look));
    }

    // Saved connectors ("Yours" tile grid).
    let content_w = crate::host::content_width(host);
    if !list.is_empty() {
        let tile_cols = if content_w <= 420.0 {
            2
        } else if content_w <= 640.0 {
            3
        } else {
            4
        };
        let mut tiles = el().key("mcp-yours-tiles").w_full().min_w(0.0).equal_columns(tile_cols).gap(12.0);
        for server in &list {
            let status = tile_status_for(server, &live, live_loaded, &presets, catalog_ready, &approvals);
            tiles = tiles.child(detail::connector_tile::<H>(server, status.as_ref(), look));
        }
        root = root.child(
            col()
                .key("mcp-yours-section")
                .role("region")
                .label("Yours")
                .w_full()
                .min_w(0.0)
                .gap(12.0)
                .child(text("Yours").role("heading").level(2).label("Yours").font(t.large_strong).color(p.text).mx(4.0))
                .child(tiles),
        );
    }

    // Directory section ("Add more" / "Add a connector").
    let owned_server = |entry_id: &str| -> Option<&McpServer> {
        list.iter().find(|server| {
            server.preset_id.as_deref() == Some(entry_id)
                && (presets_res.is_err()
                    || presets.iter().any(|st| st.preset.id == entry_id && st.server_id == server.id && st.configured))
        })
    };
    let offered: Vec<ConnectorCatalogEntry> = connector_catalog()
        .into_iter()
        .filter(|entry| entry.is_offered(host.mcp_mac_app_connectors_supported()))
        .collect();
    let categories = connector_categories(&offered);
    let active_cat = ui.active_category();
    let narrowed = !ui.search.text.trim().is_empty() || active_cat != "all";
    let results: Vec<ConnectorSearchResult> = filter_connector_catalog(&offered, &ui.search.text, active_cat)
        .into_iter()
        .filter(|item| narrowed || owned_server(&item.entry.id).is_none())
        .collect();
    let shown_count =
        if narrowed || ui.show_all_directory { results.len() } else { results.len().min(DIRECTORY_SHOWN_FIRST) };
    let shown_results = &results[..shown_count];

    let mut category_bar = row()
        .key("mcp-category-bar")
        .role("group")
        .label("Filter connectors by category")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .gap(6.0);
    for cat in std::iter::once("all".to_owned()).chain(categories) {
        let selected = active_cat == cat;
        let label = if cat == "all" { "All categories".to_owned() } else { cat.clone() };
        let mut chip = Button::new(format!("mcp-cat-{cat}"), &label)
            .variant(if selected { Variant::Muted } else { Variant::Transparent })
            .size(Size::Small)
            .pressed(selected)
            .tint(if selected { p.text } else { p.text2 })
            .on_press(move |h: &mut H, _tx| {
                h.settings_ui_mut().mcp.category.clone_from(&cat);
            })
            .build(p, t);
        if selected {
            chip = chip.fill(p.list_selection);
        }
        category_bar = category_bar.child(chip);
    }

    // `.settings-plugin-grid`: two columns, one at a settings content width of 720 or less.
    let cols_per_row = if content_w <= 720.0 { 1 } else { 2 };
    let mut grid = el().key("mcp-directory-grid").w_full().min_w(0.0).equal_columns(cols_per_row).gap(12.0);
    for item in shown_results {
        let preset_state = presets.iter().find(|s| s.preset.id == item.entry.id);
        let saved = owned_server(&item.entry.id);
        let existing = preset_state.and_then(|s| {
            list.iter().find(|srv| srv.id == s.server_id && srv.preset_id.as_deref() == Some(s.preset.id.as_str()))
        });
        let alt_owned_id = item
            .entry
            .availability
            .as_ref()
            .and_then(|a| a.alternative_id.as_deref())
            .and_then(owned_server)
            .map(|s| s.id.clone());
        grid = grid.child(connector_card::<H>(
            item,
            if catalog_ready { preset_state } else { None },
            existing,
            saved.map(|s| s.id.as_str()),
            alt_owned_id.as_deref(),
            catalog_ready,
            look,
        ));
    }

    let dir_heading = if list.is_empty() { "Add a connector" } else { "Add more" };
    let mut directory_title = row()
        .items_center()
        .gap(6.0)
        .child(text(dir_heading).role("heading").level(2).label(dir_heading).font(t.large_strong).color(p.text))
        .child(
            info_hint_trigger(MCP_DIRECTORY_HINT_KEY, "the connector directory", ui.directory_hint_open, p).on_press(
                |h: &mut H| {
                    let mcp = &mut h.settings_ui_mut().mcp;
                    mcp.directory_hint_open = !mcp.directory_hint_open;
                },
            ),
        );
    if ui.directory_hint_open {
        directory_title = directory_title.child(info_hint_content(
            "mcp-directory-hint-content",
            MCP_DIRECTORY_HINT_KEY,
            "Hosted connectors sign in with your account or use an API key. Aiden stores it encrypted on this device and sends it only to that service.\n\nNeed something else? Add a custom connector for any MCP server.",
            &look.m,
            p,
            t,
        ));
    }

    let mut directory = col()
        .key("mcp-directory-section")
        .role("region")
        .label(dir_heading)
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(directory_title.mx(4.0))
        .child(
            ListSearch {
                key: MCP_SEARCH_KEY,
                noun: "connectors",
                placeholder: Some("Search connectors and apps…"),
                aria_label: Some("Search connectors"),
                edit: &ui.search,
                access: search_access::<H>,
                full_width: true,
                clearable: true,
                clear_label: None,
                focus: Focus { focused: ui.search_focused, set: |h: &mut H, on| set_search_focus(h, on) },
            }
            .build(p, t),
        )
        .child(category_bar);

    if narrowed {
        let count_text = format!("{} connector{}", results.len(), if results.len() == 1 { "" } else { "s" });
        directory = directory.child(text(count_text).font(t.small).color(p.text3));
    }
    directory = directory.child(grid);

    if !narrowed && results.len() > DIRECTORY_SHOWN_FIRST {
        let toggle_label =
            if ui.show_all_directory { "Show fewer".to_owned() } else { format!("Show all {}", results.len()) };
        directory = directory.child(
            row().w_full().justify_center().child(
                Button::new(MCP_DIRECTORY_SHOW_ALL_KEY, toggle_label)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .tint(p.text2)
                    .on_press(|h: &mut H, _tx| {
                        let mcp = &mut h.settings_ui_mut().mcp;
                        mcp.show_all_directory = !mcp.show_all_directory;
                    })
                    .build(p, t),
            ),
        );
    }

    root = root.child(directory);
    root
}

/// `SettingsPageHeading` with its `InfoHint` and actions (`.settings-page-heading.flex`:
/// margin 0 4 26, `items-start justify-between gap-4`, wrapping at a content width of 540 or
/// less); the title block takes the free width.
fn page_heading_with_hint<H: SettingsHost + 'static>(host: &H, actions: El, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let open = host.settings_ui().mcp.heading_hint_open;
    let mut title_row = row()
        .items_center()
        .gap(6.0)
        .child(text("Connectors").role("heading").level(2).label("Connectors").font(t.settings_group).color(p.text))
        .child(info_hint_trigger(MCP_HEADING_HINT_KEY, "connectors", open, p).on_press(|h: &mut H| {
            let mcp = &mut h.settings_ui_mut().mcp;
            mcp.heading_hint_open = !mcp.heading_hint_open;
        }));
    if open {
        title_row = title_row.child(info_hint_content(
            "mcp-heading-hint-content",
            MCP_HEADING_HINT_KEY,
            "Enabled connectors give the assistant their tools. Tool inputs are sent to that service.\n\nFolder access in a workspace is a separate permission.",
            &look.m,
            p,
            t,
        ));
    }
    let title_block = col().grow(1.0).min_w(0.0).child(title_row).child(
        text("Connect apps and tool servers the assistant can use.")
            .font(t.small.lh(t.small.size * 1.5))
            .color(p.text2)
            .mt(6.0)
            .wrap(),
    );
    let mut heading = row()
        .key("settings-page-heading")
        .mx(4.0)
        .mb(26.0)
        .min_w(0.0)
        .items_start()
        .justify_between()
        .gap(16.0)
        .child(title_block)
        .child(actions);
    if crate::host::is_narrow_content(host) {
        heading = heading.flex_wrap();
    }
    heading
}

fn load_error_callout<H: SettingsHost + 'static>(label: &str, err: &str, kind: &'static str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    row()
        .key(format!("mcp-load-error-{kind}"))
        .role("alert")
        .w_full()
        .padding(12.0)
        .gap(12.0)
        .items_center()
        .justify_between()
        .radius(RADII.card)
        .fill(p.status(Tone::Red).surface)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(text(format!("Couldn’t load {label}")).font(t.small_strong).color(p.status(Tone::Red).ink))
                .child(text(err).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        )
        .child(
            Button::new(format!("mcp-retry-{kind}"), "Retry")
                .aria_label(format!("Retry loading {label}"))
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |h: &mut H, _tx| {
                    h.mcp_retry_load(kind);
                })
                .build(p, t),
        )
}

fn connector_card<H: SettingsHost + 'static>(
    item: &ConnectorSearchResult,
    state: Option<&McpPresetStateRecord>,
    existing: Option<&McpServer>,
    owned_server_id: Option<&str>,
    alt_owned_server_id: Option<&str>,
    catalog_ready: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let entry = &item.entry;
    let available = entry.is_available();
    let alternative =
        entry.availability.as_ref().and_then(|a| a.alternative_id.as_deref()).and_then(get_connector_catalog_entry);

    let mut body = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(&entry.name).font(t.strong).color(p.text).truncate())
        .child(text(&entry.tagline).font(t.small).color(p.text2).wrap());

    if item.matched_alias.is_some()
        && let Some(hint) = alias_hint(&entry.id)
    {
        body = body.child(text(hint).font(t.small).color(p.accent).wrap());
    }

    if !available && let Some(avail) = &entry.availability {
        body = body.child(
            col().role("note").w_full().min_w(0.0).child(text(&avail.reason).font(t.small).color(p.text2).wrap()),
        );
    }

    body = body.child(text(&entry.vendor).font(t.small).color(p.text3).truncate().mt(2.0));

    let action = if let Some(saved_id) = owned_server_id {
        let target_id = saved_id.to_owned();
        Some(
            Button::new(format!("mcp-card-open-{}", entry.id), "Open")
                .aria_label(format!("Open {}", entry.name))
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |h: &mut H, tx: &mut Tx| {
                    h.settings_ui_mut().mcp.open_detail(&target_id);
                    tx.focus(detail::MCP_DETAIL_BACK_KEY, true);
                })
                .build(p, t),
        )
    } else if available {
        let state_owned = state.cloned();
        let existing_owned = existing.cloned();
        Some(
            Button::new(format!("mcp-card-action-{}", entry.id), "Set Up")
                .aria_label(format!("Set Up {}", entry.name))
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(!catalog_ready)
                .on_press(move |h: &mut H, tx| {
                    if let Some(st) = state_owned.clone() {
                        open_preset_setup(h, st, existing_owned.clone(), tx);
                    } else {
                        h.toast_error("This connector’s details are unavailable. Reload Settings and try again.", None);
                    }
                })
                .build(p, t),
        )
    } else if let Some(alt) = alternative {
        let alt_id = alt.id.clone();
        let alt_owned = alt_owned_server_id.map(str::to_owned);
        let alt_label = format!("Use {} instead of {}", alt.name, entry.name);
        Some(
            Button::new(format!("mcp-card-alt-{}", entry.id), format!("Use {}", alt.name))
                .aria_label(&alt_label)
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(move |h: &mut H, tx| {
                    if let Some(saved_id) = alt_owned.as_deref() {
                        h.settings_ui_mut().mcp.open_detail(saved_id);
                        tx.focus(detail::MCP_DETAIL_BACK_KEY, true);
                        return;
                    }
                    let mcp = &mut h.settings_ui_mut().mcp;
                    mcp.search = TextEdit::default();
                    mcp.category = "all".to_owned();
                    mcp.show_all_directory = true;
                    tx.focus(connector_card_key(&alt_id), true);
                })
                .build(p, t),
        )
    } else {
        None
    };

    let mut card = row()
        .key(connector_card_key(&entry.id))
        .role("group")
        .label(entry.name.clone())
        .focusable(true)
        .min_w(0.0)
        .padding(16.0)
        .gap(16.0)
        .items_center()
        .radius(SETTINGS.card_radius)
        .fill(settings_card_fill(p))
        .focus_default(p)
        .child(
            el().w(48.0)
                .h(48.0)
                .radius(RADII.card)
                .fill(p.control)
                .items_center()
                .justify_center()
                .child(mcp_preset_icon(&entry.id, &entry.name, 24.0, look)),
        )
        .child(body);
    if let Some(btn) = action {
        card = card.child(btn);
    }
    p.apply_shadows(card, p.elevation.control)
}

#[allow(clippy::expect_used, reason = "dialog inputs only mount while editing state is Some")]
fn custom_editor_dialog<H: SettingsHost + 'static>(host: &H, editor: &McpEditorState, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let title = if editor.original.name.is_empty() {
        "Add custom connector".to_owned()
    } else {
        format!("Edit {}", editor.original.name)
    };
    let metadata_err = if editor.transport != McpTransport::Stdio && editor.oauth {
        mcp_oauth_metadata_field_error(&editor.auth_server_metadata_url.text)
    } else {
        None
    };
    let draft = editor.build();
    let confirm_disabled = metadata_err.is_some()
        || editor.name.text.trim().is_empty()
        || if editor.transport == McpTransport::Stdio {
            editor.command.text.trim().is_empty()
        } else {
            editor.url.text.trim().is_empty()
        };

    let mut body = col().w_full().gap(12.0);

    // Dependents warning when editing an existing server's connection.
    if !editor.is_new && mcp_connection_changed(&editor.original, &draft) {
        let deps = host.mcp_dependents(&editor.original.id);
        let schedules: Vec<String> = deps.schedules.iter().map(|s| s.name.clone()).collect();
        let bots: Vec<String> = deps.bots.iter().map(|b| b.name.clone()).collect();
        if let Some(summary) = mcp_dependents_summary(&schedules, &bots) {
            let verb = if schedules.len() + bots.len() == 1 { "uses" } else { "use" };
            body = body.child(
                el().w_full()
                    .padding(12.0)
                    .radius(RADII.card)
                    .fill(p.status(Tone::Warning).surface)
                    .child(
                        text(format!(
                            "{summary} {verb} this server. Changing how Aiden connects to it asks for their approval again after you save."
                        ))
                        .font(t.small)
                        .color(p.status(Tone::Warning).ink)
                        .wrap(),
                    ),
            );
        }
    }

    // Name, Description, Connection transport selector.
    body = body
        .child(field(
            "mcp-editor-name-field",
            "Name",
            None,
            input(
                "mcp-editor-name",
                "Name",
                &editor.name,
                |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").name,
                "My connector",
                (false, false),
                Focus {
                    focused: editor.focused_field.as_deref() == Some("name"),
                    set: |h: &mut H, on| {
                        if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                            ed.focused_field = on.then(|| "name".to_owned());
                        }
                    },
                },
                p,
                t,
            )
            .w_full(),
            FieldLayout::Split,
            look,
        ))
        .child(field(
            "mcp-editor-description-field",
            "Description",
            Some("Optional context to help Aiden find this connector’s tools."),
            input(
                "mcp-editor-description",
                "Connector description",
                &editor.description,
                |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").description,
                "",
                (false, false),
                Focus {
                    focused: editor.focused_field.as_deref() == Some("description"),
                    set: |h: &mut H, on| {
                        if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                            ed.focused_field = on.then(|| "description".to_owned());
                        }
                    },
                },
                p,
                t,
            ),
            FieldLayout::Vertical,
            look,
        ))
        .child(field(
            "mcp-editor-connection-field",
            "Connection",
            None,
            {
                let mut control = col().child(select_trigger(
                    MCP_EDITOR_CONNECTION_KEY,
                    "Connection",
                    transport_label(editor.transport),
                    editor.connection_menu_open,
                    (SelectSize::Small, false),
                    |host: &mut H| toggle_connection_menu(host),
                    p,
                    t,
                ));
                if editor.connection_menu_open {
                    let entries = [McpTransport::Stdio, McpTransport::Http].map(|transport| {
                        MenuEntry::Item(MenuItem::new(transport.as_str(), transport_label(transport)))
                    });
                    control = control.child(menu(
                        "mcp-editor-transport-menu",
                        MCP_EDITOR_CONNECTION_KEY,
                        &entries,
                        Some(usize::from(editor.transport != McpTransport::Stdio)),
                        MenuHandlers {
                            select: std::rc::Rc::new(|h: &mut H, id: &str, _tx: &mut Tx| {
                                if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                    ed.connection_menu_open = false;
                                    ed.transport = if id == McpTransport::Stdio.as_str() {
                                        McpTransport::Stdio
                                    } else {
                                        McpTransport::Http
                                    };
                                    ed.auth_provider.clear();
                                    ed.approved_provider_connection = None;
                                }
                            }),
                            highlight: std::rc::Rc::new(|_h: &mut H, _row: Option<usize>| {}),
                            dismiss: Box::new(|h: &mut H, _tx: &mut Tx| toggle_connection_menu(h)),
                        },
                        &look.m,
                        p,
                        t,
                    ));
                }
                control
            },
            FieldLayout::Trailing,
            look,
        ));

    if editor.transport == McpTransport::Stdio {
        body = body
            .child(field(
                "mcp-editor-command-field",
                "Command",
                None,
                input(
                    "mcp-editor-command",
                    "Command",
                    &editor.command,
                    |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").command,
                    "npx",
                    (false, false),
                    Focus {
                        focused: editor.focused_field.as_deref() == Some("command"),
                        set: |h: &mut H, on| {
                            if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                ed.focused_field = on.then(|| "command".to_owned());
                            }
                        },
                    },
                    p,
                    t,
                )
                .w_full(),
                FieldLayout::Split,
                look,
            ))
            .child(field(
                "mcp-editor-args-field",
                "Arguments",
                Some("One argument per line, passed to the command exactly as written. Spaces inside a line stay part of that argument."),
                textarea(
                    "mcp-editor-args",
                    "Arguments",
                    &editor.args,
                    |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").args,
                    "-y\n@modelcontextprotocol/server-filesystem\n/Users/me/My Documents",
                    (false, false),
                    Density::Default,
                    Focus {
                        focused: editor.focused_field.as_deref() == Some("args"),
                        set: |h: &mut H, on| {
                            if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                ed.focused_field = on.then(|| "args".to_owned());
                            }
                        },
                    },
                    p,
                    t,
                )
                .spellcheck(false)
                .min_h(84.0)
                .max_h(160.0),
                FieldLayout::Vertical,
                look,
            ))
            .child(secret_fields_section::<H>(true, &editor.env, editor.focused_field.as_deref(), false, look));
    } else {
        let provider_locked = !editor.auth_provider.is_empty();
        let mut oauth_sw = switch(
            "mcp-editor-oauth-switch",
            "OAuth sign-in",
            editor.oauth,
            move |h: &mut H| {
                if !provider_locked && let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                    ed.oauth = !ed.oauth;
                    if !ed.oauth {
                        ed.set_authorized(false);
                    }
                }
            },
            p,
        );
        if provider_locked {
            oauth_sw = oauth_sw.disabled(true);
        }
        body = body
            .child(field(
                "mcp-editor-url-field",
                "Server URL",
                None,
                input(
                    "mcp-editor-url",
                    "Server URL",
                    &editor.url,
                    |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").url,
                    "https://example.com/mcp",
                    (false, false),
                    Focus {
                        focused: editor.focused_field.as_deref() == Some("url"),
                        set: |h: &mut H, on| {
                            if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                ed.focused_field = on.then(|| "url".to_owned());
                            }
                        },
                    },
                    p,
                    t,
                )
                .w_full(),
                FieldLayout::Split,
                look,
            ))
            .child(secret_fields_section::<H>(
                false,
                &editor.headers,
                editor.focused_field.as_deref(),
                provider_locked,
                look,
            ))
            .child(field(
                "mcp-editor-oauth-field",
                "OAuth sign-in",
                Some("For hosted servers that require browser authorization instead of (or with) a key."),
                oauth_sw,
                FieldLayout::Trailing,
                look,
            ));

        let shareable = mcp_shareable_providers(&host.mcp_shareable_providers(), &editor.auth_provider);
        let provider_conn = provider_connection(&editor.auth_provider, &editor.url.text, editor.transport);
        let provider_approved = editor.approved_provider_connection.as_deref() == Some(provider_conn.as_str());
        let shareable_now = mcp_shareable_providers(&host.mcp_shareable_providers(), "");
        let provider_offered = shareable_now.iter().any(|item| item.id == editor.auth_provider);
        body = body.child(mcp_provider_auth_fields(
            &editor.auth_provider,
            editor.url.text.trim(),
            provider_approved,
            editor.provider_authorizing,
            editor.name.text.trim().is_empty()
                || editor.url.text.trim().is_empty()
                || editor.auth_provider.is_empty()
                || (!provider_approved && !provider_offered),
            &shareable,
            editor.provider_menu_open,
            McpProviderAuthHandlers {
                toggle_picker: std::rc::Rc::new(|h: &mut H| {
                    if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                        ed.provider_menu_open = !ed.provider_menu_open;
                    }
                }),
                on_provider_change: std::rc::Rc::new(|h: &mut H, id: &str| {
                    if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                        ed.provider_menu_open = false;
                        ed.set_auth_provider(id);
                    }
                }),
                on_consent: Box::new(|h: &mut H, allowed, _tx| editor_provider_consent(h, allowed)),
            },
            look,
        ));

        if editor.oauth {
            body = body.child(field(
                "mcp-editor-oauth-client-id-field",
                "OAuth client ID",
                Some(&format!(
                    "Optional, for servers that don’t register apps automatically. Register an app with the provider using the redirect URI {MCP_OAUTH_REDIRECT_URI}, then enter its client ID. Changing it requires signing in again."
                )),
                {
                    let mut client_id = input(
                        "mcp-editor-oauth-client-id",
                        "OAuth client ID",
                        &editor.oauth_client_id,
                        |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").oauth_client_id,
                        "Register automatically",
                        (false, false),
                        Focus {
                            focused: editor.focused_field.as_deref() == Some("oauth_client_id"),
                            set: |h: &mut H, on| {
                                if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                    ed.focused_field = on.then(|| "oauth_client_id".to_owned());
                                }
                            },
                        },
                        p,
                        t,
                    );
                    client_id = client_id.spellcheck(false);
                    client_id
                },
                FieldLayout::Vertical,
                look,
            ));

            if !editor.oauth_client_id.text.trim().is_empty() {
                let secret_control = if editor.oauth_client_secret_saved() {
                    row()
                        .w_full()
                        .min_w(0.0)
                        .gap(8.0)
                        .items_center()
                        .child(
                            text("••••••••")
                                .label("Saved OAuth client secret")
                                .font(t.small)
                                .color(p.text2)
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(
                            Button::new("mcp-editor-replace-oauth-secret", "Replace")
                                .aria_label("Replace OAuth client secret")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .on_press(|h: &mut H, _tx| {
                                    if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                        ed.oauth_client_secret.saved = false;
                                        ed.oauth_client_secret.value = new_secret_value();
                                    }
                                })
                                .build(p, t),
                        )
                } else {
                    // A saved marker that no longer applies is never drawn or sent: the field
                    // starts empty and the first edit replaces the marker.
                    let empty = new_secret_value();
                    let shown =
                        if editor.oauth_client_secret.saved { &empty } else { &editor.oauth_client_secret.value };
                    bound_input::<H>(
                        BoundInput {
                            key: "mcp-editor-oauth-client-secret".to_owned(),
                            label: "OAuth client secret".to_owned(),
                            placeholder: "None",
                            focused: editor.focused_field.as_deref() == Some("mcp-editor-oauth-client-secret"),
                            disabled: false,
                            invalid: false,
                            mono: true,
                        },
                        shown,
                        |h: &mut H| {
                            let mcp = &mut h.settings_ui_mut().mcp;
                            match mcp.editing.as_mut() {
                                Some(ed) => {
                                    let secret = &mut ed.oauth_client_secret;
                                    if secret.saved {
                                        secret.saved = false;
                                        secret.value = new_secret_value();
                                    }
                                    &mut secret.value
                                }
                                None => &mut mcp.scratch_edit,
                            }
                        },
                        look,
                    )
                };
                body = body.child(field(
                    "mcp-editor-oauth-client-secret-field",
                    "OAuth client secret",
                    Some("Only if the provider issued one. Stored encrypted on this device, not in config.json, and never shown again."),
                    secret_control,
                    FieldLayout::Vertical,
                    look,
                ));
            }

            body = body
                .child(mcp_oauth_metadata_field(
                    "mcp-editor-oauth-metadata",
                    &editor.auth_server_metadata_url,
                    editor.focused_field.as_deref() == Some("oauth_metadata"),
                    |h: &mut H| &mut h.settings_ui_mut().mcp.editing.as_mut().expect("editor").auth_server_metadata_url,
                    |h: &mut H, on| {
                        if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                            ed.focused_field = on.then(|| "oauth_metadata".to_owned());
                        }
                    },
                    look,
                ))
                .child(field(
                    "mcp-editor-authorize-field",
                    "Authorize",
                    Some(if editor.authorizing {
                        "Finish signing in in your browser, or cancel."
                    } else if editor.needs_sign_in {
                        "Your sign-in expired or was revoked. Sign in again to reconnect."
                    } else if editor.is_authorized() {
                        "Signed in. Re-run to refresh access."
                    } else {
                        "Opens your browser to sign in."
                    }),
                    sign_in_controls(
                        editor.authorizing,
                        editor.is_authorized(),
                        editor.needs_sign_in,
                        editor.has_session,
                        editor.signing_out,
                        editor.url.text.trim().is_empty() || metadata_err.is_some(),
                        |h: &mut H, _tx| editor_authorize(h),
                        |h: &mut H, _tx| {
                            if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                ed.cancelled_sign_in = true;
                                ed.authorizing = false;
                                let id = ed.original.id.clone();
                                drop(h.mcp_cancel_authorize(&id));
                            }
                        },
                        |h: &mut H, _tx| {
                            let Some(id) = h.settings_ui().mcp.editing.as_ref().map(|e| e.original.id.clone()) else {
                                return;
                            };
                            match h.mcp_sign_out(&id) {
                                Ok(()) => {
                                    if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                                        ed.set_authorized(false);
                                        ed.needs_sign_in = false;
                                        ed.has_session = false;
                                    }
                                    h.toast_success("Signed out.", None);
                                }
                                Err(err) => h.toast_error(&format!("Couldn’t sign out: {err}"), None),
                            }
                        },
                        look,
                    ),
                    FieldLayout::Vertical,
                    look,
                ));
        }
    }

    body = body.child(field(
        "mcp-editor-test-field",
        "Test",
        None,
        Button::new("mcp-editor-test", if editor.testing { "Connecting…" } else { "Test connection" })
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(editor.testing || editor.name.text.trim().is_empty() || metadata_err.is_some())
            .on_press(|h: &mut H, _tx| {
                let Some(draft) = h.settings_ui().mcp.editing.as_ref().map(McpEditorState::build) else { return };
                if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                    ed.testing = true;
                }
                let result = h.mcp_test_draft(&draft, None);
                if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                    ed.testing = false;
                }
                match result {
                    Ok(status) => match format_test_status_toast(&status) {
                        Ok(msg) => h.toast_success(&msg, None),
                        Err(msg) => h.toast_error(&msg, None),
                    },
                    Err(err) => h.toast_error(&err, None),
                }
            })
            .build(p, t),
        FieldLayout::Trailing,
        look,
    ));

    if let Some(err) = &editor.save_error {
        body = body.child(
            el().role("alert")
                .child(text(format!("Couldn’t save: {err}")).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }

    let footer = dialog_footer(
        DialogActions {
            key: MCP_EDITOR_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(if editor.saving { "Saving…" } else { "Save" }),
            confirm_hidden: false,
            confirm_disabled,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| close_custom_editor(h)),
            on_confirm: Box::new(|h: &mut H, _tx: &mut Tx| {
                let Some(draft) = h.settings_ui().mcp.editing.as_ref().map(McpEditorState::build) else { return };
                match h.mcp_save(&draft, McpSaveOptions { approve_launch: true, from_editor: false }) {
                    McpHostCall::Ready(Ok(_)) => {
                        if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                            ed.saved_by_user = true;
                        }
                        close_editor_dialog(h);
                    }
                    McpHostCall::Ready(Err(err)) => {
                        if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                            ed.save_error = Some(err.clone());
                        }
                        let label = if draft.name.is_empty() { "this connector" } else { &draft.name };
                        h.toast_error(&format!("Couldn’t save {label}: {err}"), None);
                    }
                    McpHostCall::Pending => {}
                }
            }),
        },
        &editor.dialog,
        p,
        t,
    );

    dialog(
        DialogFrame {
            key: MCP_EDITOR_DIALOG_KEY,
            title: &title,
            description: Some("A local command or a remote MCP server whose tools the assistant can use."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &editor.dialog,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| close_custom_editor(h),
        &look.m,
        p,
        t,
    )
}

fn secret_fields_section<H: SettingsHost + 'static>(
    is_env: bool,
    fields: &[McpSecretFieldDraft],
    focused: Option<&str>,
    disabled: bool,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let noun = if is_env { "variable" } else { "header" };
    let title = if is_env { "Environment" } else { "Headers" };
    let key_prefix = if is_env { "mcp-env" } else { "mcp-header" };
    let mut rows = col().w_full().min_w(0.0).gap(8.0);
    for (idx, item) in fields.iter().enumerate() {
        let field_label =
            if item.name.text.trim().is_empty() { format!("new {noun}") } else { item.name.text.trim().to_owned() };
        let name_key = format!("{key_prefix}-name-{idx}");
        let name_input = bound_input::<H>(
            BoundInput {
                key: name_key.clone(),
                label: if is_env { "Variable name" } else { "Header name" }.to_owned(),
                placeholder: if is_env { "API_KEY" } else { "Authorization" },
                focused: focused == Some(name_key.as_str()),
                disabled,
                invalid: false,
                mono: true,
            },
            &item.name,
            move |h: &mut H| secret_edit(h, is_env, idx, true),
            look,
        );
        let value_el = if item.saved {
            row()
                .grow(1.0)
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(
                    text("••••••••")
                        .label(format!("Saved value of {field_label}"))
                        .font(t.small)
                        .color(p.text2)
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    Button::new(format!("{key_prefix}-replace-{idx}"), "Replace")
                        .aria_label(format!("Replace value of {field_label}"))
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(disabled)
                        .on_press(move |h: &mut H, _tx| {
                            if let Some(f) = secret_field_draft(h, is_env, idx) {
                                f.saved = false;
                                f.visible = false;
                                f.value = new_secret_value();
                            }
                        })
                        .build(p, t),
                )
        } else {
            let value_key = format!("{key_prefix}-value-{idx}");
            bound_input::<H>(
                BoundInput {
                    key: value_key.clone(),
                    label: format!("Value of {field_label}"),
                    placeholder: if is_env { "Value" } else { "Bearer …" },
                    focused: focused == Some(value_key.as_str()),
                    disabled,
                    invalid: false,
                    mono: true,
                },
                &item.value,
                move |h: &mut H| secret_edit(h, is_env, idx, false),
                look,
            )
        };
        rows = rows.child(
            row().w_full().min_w(0.0).gap(8.0).items_center().child(name_input).child(value_el).child(
                Button::new(format!("{key_prefix}-remove-{idx}"), "")
                    .aria_label(format!("Remove {field_label}"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(disabled)
                    .icon(&aiden_icons::lucide::X)
                    .icon_only()
                    .on_press(move |h: &mut H, _tx| {
                        if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                            let list = if is_env { &mut ed.env } else { &mut ed.headers };
                            if idx < list.len() {
                                list.remove(idx);
                            }
                        }
                    })
                    .build(p, t),
            ),
        );
    }
    rows = rows.child(
        row().child(
            Button::new(format!("mcp-add-{noun}"), format!("Add {noun}"))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(disabled)
                .icon(&aiden_icons::lucide::PLUS)
                .on_press(move |h: &mut H, _tx| {
                    if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                        let id = ed.next_field_id;
                        ed.next_field_id += 1;
                        let list = if is_env { &mut ed.env } else { &mut ed.headers };
                        list.push(McpSecretFieldDraft {
                            key: format!("field-{id}"),
                            name: TextEdit::default(),
                            value: new_secret_value(),
                            saved: false,
                            visible: false,
                        });
                    }
                })
                .build(p, t),
        ),
    );
    field(
        if is_env { "mcp-editor-env-field" } else { "mcp-editor-headers-field" },
        title,
        Some(STORED_SECRET_DESCRIPTION),
        rows,
        FieldLayout::Vertical,
        look,
    )
}

/// One env or header row of the open editor.
fn secret_field_draft(host: &mut dyn SettingsHost, is_env: bool, idx: usize) -> Option<&mut McpSecretFieldDraft> {
    let ed = host.settings_ui_mut().mcp.editing.as_mut()?;
    if is_env { ed.env.get_mut(idx) } else { ed.headers.get_mut(idx) }
}

/// `SelectItem` copy for a transport.
fn transport_label(transport: McpTransport) -> &'static str {
    if transport == McpTransport::Stdio { "Local command (stdio)" } else { "Remote URL (Streamable HTTP)" }
}

fn toggle_connection_menu(host: &mut dyn SettingsHost) {
    if let Some(ed) = host.settings_ui_mut().mcp.editing.as_mut() {
        ed.connection_menu_open = !ed.connection_menu_open;
    }
}

/// The name (or value) `TextEdit` of an env/header row; the scratch value once the row is gone.
fn secret_edit(host: &mut dyn SettingsHost, is_env: bool, idx: usize, name: bool) -> &mut TextEdit {
    let mcp = &mut host.settings_ui_mut().mcp;
    let row = mcp.editing.as_mut().and_then(|ed| if is_env { ed.env.get_mut(idx) } else { ed.headers.get_mut(idx) });
    match row {
        Some(f) if name => &mut f.name,
        Some(f) => &mut f.value,
        None => &mut mcp.scratch_edit,
    }
}

/// What [`bound_input`] draws.
struct BoundInput {
    key: String,
    label: String,
    placeholder: &'static str,
    focused: bool,
    disabled: bool,
    invalid: bool,
    /// `font-mono`.
    mono: bool,
}

/// The shared `Input` (`aiden_ui::components::field::input`: h 32, px 12, radius control,
/// `border-field`, `input` fill deepening to `control` on focus) bound through a capturing
/// accessor, for rows whose `TextEdit` is addressed by index.
fn bound_input<H: SettingsHost + 'static>(
    spec: BoundInput,
    edit: &TextEdit,
    access: impl for<'a> Fn(&'a mut H) -> &'a mut TextEdit + 'static,
    look: &Look,
) -> El {
    use aiden_ui::components::field::hover_border;
    let (p, t) = (&look.p, &look.t);
    let fill = if spec.focused {
        p.control
    } else if spec.invalid {
        p.status(Tone::Red).surface
    } else {
        p.input
    };
    let focus_id = spec.key.clone();
    let field_el = rune::text_input(edit, if spec.mono { t.regular.mono() } else { t.regular })
        .key(spec.key.clone())
        .label(spec.label)
        .single_line()
        .placeholder(spec.placeholder.to_owned(), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .min_w(0.0)
        .no_focus_ring()
        .on_focus_change(move |h: &mut H, on: bool, _tx: &mut Tx| {
            if let Some(ed) = h.settings_ui_mut().mcp.editing.as_mut() {
                if on {
                    ed.focused_field = Some(focus_id.clone());
                } else if ed.focused_field.as_deref() == Some(focus_id.as_str()) {
                    ed.focused_field = None;
                }
            }
        })
        .on_edit(access);
    let mut shell = row()
        .key(format!("{}-shell", spec.key))
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(fill)
        .focus_within_flat()
        .child(field_el);
    if spec.disabled {
        shell = shell.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    }
    shell
}

#[allow(clippy::too_many_arguments)]
fn sign_in_controls<H: SettingsHost + 'static>(
    authorizing: bool,
    authorized: bool,
    needs_sign_in: bool,
    has_session: bool,
    signing_out: bool,
    disabled: bool,
    on_authorize: impl Fn(&mut H, &mut Tx) + 'static,
    on_cancel: impl Fn(&mut H, &mut Tx) + 'static,
    on_sign_out: impl Fn(&mut H, &mut Tx) + 'static,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut r = row().gap(8.0).items_center().flex_wrap();
    if authorizing {
        r = r.child(text("Waiting for browser…").font(t.small).color(p.text2)).child(
            Button::new("mcp-cancel-sign-in", "Cancel sign-in")
                .variant(Variant::Filled)
                .size(Size::Small)
                .on_press(on_cancel)
                .build(p, t),
        );
    } else {
        let label = if needs_sign_in {
            "Sign in again"
        } else if authorized {
            "Re-authorize"
        } else {
            "Authorize"
        };
        r = r.child(
            Button::new("mcp-authorize-btn", label)
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(disabled || signing_out)
                .on_press(on_authorize)
                .build(p, t),
        );
        if needs_sign_in {
            r = r.child(badge("Needs sign-in", BadgeColor::Warning, true, p, t));
        } else if authorized {
            let green = p.status(Tone::Green).ink;
            r = r.child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(icon(&aiden_icons::lucide::SHIELD_CHECK, 16.0).color(green))
                    .child(text("Authorized").font(t.small).color(green)),
            );
        }
        if authorized || needs_sign_in || has_session {
            r = r.child(
                Button::new("mcp-sign-out-btn", if signing_out { "Signing out…" } else { "Sign out" })
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(signing_out)
                    .on_press(on_sign_out)
                    .build(p, t),
            );
        }
    }
    r
}

/// `handleProviderConsent(allowed)`: saves the draft as an editor change, then asks main to
/// allow or stop the provider key for exactly that saved connection.
fn editor_provider_consent(host: &mut dyn SettingsHost, allowed: bool) {
    let Some(ed) = host.settings_ui().mcp.editing.clone() else { return };
    if let Some(ed_mut) = host.settings_ui_mut().mcp.editing.as_mut() {
        ed_mut.provider_authorizing = true;
    }
    let result = match host.mcp_save(&ed.build(), McpSaveOptions { approve_launch: false, from_editor: true }) {
        McpHostCall::Ready(Ok(saved)) => host.mcp_provider_auth(&saved, allowed).map(|()| saved),
        McpHostCall::Ready(Err(err)) => Err(err),
        McpHostCall::Pending => return,
    };
    let approved = match &result {
        Ok(saved) if allowed => Some(provider_connection(
            saved.auth_provider.as_deref().unwrap_or(""),
            saved.url.as_deref().unwrap_or(""),
            saved.transport,
        )),
        _ => None,
    };
    if let Some(ed_mut) = host.settings_ui_mut().mcp.editing.as_mut() {
        ed_mut.provider_authorizing = false;
        ed_mut.approved_provider_connection = approved;
    }
    match result {
        Ok(_) => host.toast_success(
            if allowed {
                "Provider key approved for this connector on this device."
            } else {
                "Provider key sharing stopped."
            },
            None,
        ),
        Err(err) => host.toast_error(&err, None),
    }
}

fn editor_authorize(host: &mut dyn SettingsHost) {
    let Some(ed) = host.settings_ui().mcp.editing.clone() else { return };
    if ed.url.text.trim().is_empty() {
        host.toast_error("Add the server URL before authorizing.", None);
        return;
    }
    let mut draft = ed.build();
    draft.oauth = true;
    let record = if ed.is_new || ed.stored_for_sign_in {
        draft
    } else {
        McpServer {
            transport: draft.transport,
            url: draft.url,
            headers: draft.headers,
            oauth: true,
            auth_provider: None,
            auth_server_metadata_url: draft.auth_server_metadata_url,
            oauth_client_id: draft.oauth_client_id,
            oauth_client_secret: draft.oauth_client_secret,
            ..ed.original.clone()
        }
    };
    let needs_save = ed.is_new || ed.stored_for_sign_in || mcp_connection_changed(&ed.original, &record);
    let stored = if needs_save {
        if let Some(ed_mut) = host.settings_ui_mut().mcp.editing.as_mut() {
            ed_mut.sign_in_save_pending = ed.is_new;
            ed_mut.authorizing = true;
        }
        match host.mcp_save(&record, McpSaveOptions { approve_launch: false, from_editor: true }) {
            McpHostCall::Ready(Ok(saved)) => {
                if let Some(ed_mut) = host.settings_ui_mut().mcp.editing.as_mut() {
                    ed_mut.sign_in_save_pending = false;
                    if ed.is_new {
                        ed_mut.stored_for_sign_in = true;
                    }
                }
                saved
            }
            McpHostCall::Ready(Err(err)) => {
                if let Some(ed_mut) = host.settings_ui_mut().mcp.editing.as_mut() {
                    ed_mut.sign_in_save_pending = false;
                    ed_mut.authorizing = false;
                }
                host.toast_error(&err, None);
                return;
            }
            McpHostCall::Pending => return,
        }
    } else {
        if let Some(ed_mut) = host.settings_ui_mut().mcp.editing.as_mut() {
            ed_mut.authorizing = true;
        }
        record
    };
    match host.mcp_authorize(&stored) {
        McpHostCall::Ready(res) => finish_editor_authorize(host, res),
        McpHostCall::Pending => {}
    }
}

/// Settles an async `mcp:authorize` on the custom connector editor.
pub fn finish_editor_authorize(host: &mut dyn SettingsHost, result: Result<McpAuthorizeResult, String>) {
    let closed_or_cancelled =
        host.settings_ui().mcp.editing.as_ref().is_none_or(|ed| ed.closed || ed.cancelled_sign_in);
    match result {
        Ok(res) if !closed_or_cancelled => {
            if let Some(ed) = host.settings_ui_mut().mcp.editing.as_mut() {
                ed.authorizing = false;
                ed.oauth = true;
                ed.set_authorized(true);
                ed.needs_sign_in = false;
                ed.has_session = true;
            }
            if let Some(conn_err) = res.connection_error {
                host.toast_error(&format!("Signed in, but connecting failed: {conn_err}"), None);
            } else {
                host.toast_success("Authorized — you're signed in.", None);
            }
        }
        Err(err) if !closed_or_cancelled => {
            if let Some(ed) = host.settings_ui_mut().mcp.editing.as_mut() {
                ed.authorizing = false;
            }
            host.toast_error(&err, None);
        }
        _ => {
            if let Some(ed) = host.settings_ui_mut().mcp.editing.as_mut() {
                ed.authorizing = false;
            }
        }
    }
}

/// Settles a pending sign-in save from the custom connector editor: an open editor goes on to
/// sign in (unless the sign-in was cancelled); a closed one never authorizes, and the record
/// stored only so it could sign in is removed again.
pub fn finish_editor_sign_in_save(host: &mut dyn SettingsHost, server_id: &str, result: Result<McpServer, String>) {
    let open = host
        .settings_ui()
        .mcp
        .editing
        .as_ref()
        .filter(|ed| ed.original.id == server_id && ed.sign_in_save_pending)
        .map(|ed| (ed.is_new, ed.cancelled_sign_in));
    let Some((is_new, cancelled)) = open else {
        if host.settings_ui_mut().mcp.pending_discard.remove(server_id) && result.is_ok() {
            drop(host.mcp_remove(server_id));
        }
        return;
    };
    let Some(ed) = host.settings_ui_mut().mcp.editing.as_mut() else { return };
    ed.sign_in_save_pending = false;
    match result {
        Ok(saved) => {
            if is_new {
                ed.stored_for_sign_in = true;
            }
            if cancelled {
                ed.authorizing = false;
                return;
            }
            if let McpHostCall::Ready(res) = host.mcp_authorize(&saved) {
                finish_editor_authorize(host, res);
            }
        }
        Err(err) => {
            ed.authorizing = false;
            if !cancelled {
                host.toast_error(&err, None);
            }
        }
    }
}

/// Settles a pending sign-in save from the preset setup dialog, as
/// [`finish_editor_sign_in_save`] does for the editor.
pub fn finish_preset_sign_in_save(host: &mut dyn SettingsHost, server_id: &str, result: Result<McpServer, String>) {
    let open = host
        .settings_ui()
        .mcp
        .setup
        .as_ref()
        .filter(|st| st.state.server_id == server_id && st.sign_in_save_pending)
        .map(|st| (st.existing.is_none(), st.cancelled_sign_in));
    let Some((is_new, cancelled)) = open else {
        if host.settings_ui_mut().mcp.pending_discard.remove(server_id) && result.is_ok() {
            drop(host.mcp_remove(server_id));
        }
        return;
    };
    let Some(st) = host.settings_ui_mut().mcp.setup.as_mut() else { return };
    st.sign_in_save_pending = false;
    match result {
        Ok(saved) => {
            if is_new {
                st.stored_for_sign_in = true;
            }
            if cancelled {
                st.authorizing = false;
                return;
            }
            if let McpHostCall::Ready(res) = host.mcp_authorize(&saved) {
                finish_preset_authorize(host, res);
            }
        }
        Err(err) => {
            st.authorizing = false;
            if !cancelled {
                host.toast_error(&err, None);
            }
        }
    }
}

fn close_custom_editor(host: &mut dyn SettingsHost) {
    let cleanup = close_editor_dialog(host).map(|mut ed| {
        ed.closed = true;
        if ed.sign_in_save_pending {
            (ed.authorizing, false, ed.original.id, true)
        } else {
            (ed.authorizing, ed.stored_for_sign_in && !ed.saved_by_user, ed.original.id, false)
        }
    });
    if let Some((was_auth, should_discard, id, pending)) = cleanup {
        if pending {
            host.settings_ui_mut().mcp.pending_discard.insert(id.clone());
        }
        if was_auth {
            drop(host.mcp_cancel_authorize(&id));
        }
        if should_discard {
            drop(host.mcp_remove(&id));
        }
    }
}

#[allow(clippy::expect_used, reason = "dialog inputs only mount while setup state is Some")]
fn preset_setup_dialog<H: SettingsHost + 'static>(host: &H, setup: &PresetSetupState, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let preset = &setup.state.preset;
    let available = preset.is_available();
    let is_mac_app = preset.transport() == "stdio";
    let title =
        if setup.existing.is_some() { format!("Manage {}", preset.name) } else { format!("Set up {}", preset.name) };

    let mut body = col().w_full().gap(12.0);
    if !available {
        body = body.child(
            el().role("note").w_full().padding(12.0).radius(RADII.card).fill(p.status(Tone::Warning).surface).child(
                col()
                    .gap(4.0)
                    .child(
                        text(format!("{} can’t be connected yet", preset.name))
                            .font(t.small_strong)
                            .color(p.status(Tone::Warning).ink),
                    )
                    .child(
                        text(preset.availability.as_ref().map_or("", |a| a.reason.as_str()))
                            .font(t.small)
                            .color(p.status(Tone::Warning).ink)
                            .wrap(),
                    ),
            ),
        );
    } else if let Some(err) = &setup.state.error {
        let suffix = if setup.state.invalid_record {
            format!("Saving here restores {}’s official settings.", preset.name)
        } else {
            "Try again, or re-enter your credentials below.".to_owned()
        };
        body = body.child(
            el().role("alert").w_full().padding(12.0).radius(RADII.card).fill(p.status(Tone::Red).surface).child(
                col()
                    .gap(4.0)
                    .child(
                        text("This saved connection needs repair").font(t.small_strong).color(p.status(Tone::Red).ink),
                    )
                    .child(text(format!("{err} {suffix}")).font(t.small).color(p.status(Tone::Red).ink).wrap()),
            ),
        );
    }

    if setup.existing.is_some() {
        let next_enabled = !setup.enabled;
        let busy = setup.saving || setup.testing || setup.authorizing || setup.toggling;
        let mut sw = switch(
            "mcp-preset-enable-switch",
            &format!("Enable {}", preset.name),
            setup.enabled,
            move |h: &mut H| {
                if busy {
                    return;
                }
                let Some(mut record) =
                    h.settings_ui().mcp.setup.as_ref().map(|st| st.existing.clone().unwrap_or_else(|| st.build()))
                else {
                    return;
                };
                record.enabled = next_enabled;
                match h.mcp_save(&record, McpSaveOptions::default()) {
                    McpHostCall::Ready(Ok(_)) => {
                        if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                            st.enabled = next_enabled;
                            st.connection_error = None;
                        }
                    }
                    McpHostCall::Ready(Err(err)) => {
                        if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                            st.connection_error = Some(err);
                        }
                    }
                    McpHostCall::Pending => {}
                }
            },
            p,
        );
        if busy {
            sw = sw.disabled(true);
        }
        body = body.child(field(
            "mcp-preset-status-field",
            "Status",
            Some(if setup.enabled {
                "Tools from this server are available to the assistant."
            } else {
                "Disabled — the assistant cannot use this server."
            }),
            sw,
            FieldLayout::Trailing,
            look,
        ));
    }

    let is_self_hosted_mode = setup.is_self_hosted_mode();
    let effective_url = setup.effective_url();
    let has_key_for_draft = setup.has_key_for_draft();
    let confirm_disabled = if is_mac_app {
        let installed = setup.mac_app.as_ref().is_some_and(|m| m.installed && m.command.is_some());
        let open = setup.mac_app.as_ref().is_some_and(|m| m.open);
        let ready = if setup.existing.is_some() { installed } else { installed && open };
        setup.saving || setup.testing || !available || !ready
    } else {
        let cred_ready =
            mcp_preset_credential_ready(&preset.auth, has_key_for_draft, &setup.api_key.text, setup.authorized);
        setup.saving
            || setup.testing
            || setup.authorizing
            || setup.toggling
            || !available
            || setup.name.text.trim().is_empty()
            || effective_url.is_empty()
            || !cred_ready
    };

    if is_mac_app {
        let mac = setup.mac_app.clone().unwrap_or_default();
        let preset_id = preset.id.clone();
        let app_name = preset.name.clone();
        body = body
            .child(
                row()
                    .gap(8.0)
                    .items_center()
                    .child(
                        text(if mac.installed { "Installed" } else { "Not installed" })
                            .font(t.small_strong)
                            .color(p.text),
                    )
                    .child(text(if mac.open { "Open" } else { "Closed" }).font(t.small).color(p.text2)),
            )
            .child(
                row()
                    .gap(8.0)
                    .child(
                        Button::new("mcp-mac-check-again", "Check again")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press({
                                let pid = preset_id.clone();
                                move |h: &mut H, _tx| {
                                    let refreshed = h.mcp_mac_app_status(&pid);
                                    if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                        st.mac_app = Some(refreshed);
                                    }
                                }
                            })
                            .build(p, t),
                    )
                    .child(
                        Button::new("mcp-mac-open-app", format!("Open {app_name}"))
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .disabled(!mac.installed)
                            .on_press(move |h: &mut H, _tx| {
                                if h.mcp_open_mac_app(&preset_id).is_ok() {
                                    let refreshed = h.mcp_mac_app_status(&preset_id);
                                    if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                        st.mac_app = Some(refreshed);
                                    }
                                }
                            })
                            .build(p, t),
                    ),
            );
        if let Some(cmd) = &mac.command {
            body = body.child(text(cmd).font(t.code).color(p.text2).wrap());
        }
        if setup.mac_app_test_failed {
            body = body.child(
                text("Still not connecting? In iMCP, check that Enable MCP Server is on.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            );
        }
    } else {
        if let Some(sh) = &preset.self_hosted {
            let cards = [
                ChoiceCard {
                    value: PresetHostingMode::Cloud.as_str().to_owned(),
                    title: sh.cloud_label.clone(),
                    description: sh.cloud_description.clone(),
                    badge: None,
                },
                ChoiceCard {
                    value: PresetHostingMode::SelfHosted.as_str().to_owned(),
                    title: sh.self_hosted_label.clone(),
                    description: sh.self_hosted_description.clone(),
                    badge: None,
                },
            ];
            body = body.child(field(
                "mcp-preset-hosting-field",
                "Hosting",
                None,
                radio_cards(
                    "mcp-preset-hosting",
                    &format!("{} hosting", preset.name),
                    &cards,
                    setup.hosting.as_str(),
                    |h: &mut H, value: &str| {
                        if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                            st.hosting = if value == PresetHostingMode::SelfHosted.as_str() {
                                PresetHostingMode::SelfHosted
                            } else {
                                PresetHostingMode::Cloud
                            };
                            st.connection_error = None;
                        }
                    },
                    p,
                    t,
                ),
                FieldLayout::Vertical,
                look,
            ));
            if is_self_hosted_mode {
                body = body.child(field(
                    "mcp-preset-self-hosted-url-field",
                    "Server address",
                    Some(&sh.url_description),
                    input(
                        "mcp-preset-self-hosted-url",
                        "Server address",
                        &setup.self_hosted_url,
                        |h: &mut H| &mut h.settings_ui_mut().mcp.setup.as_mut().expect("setup").self_hosted_url,
                        &sh.url_placeholder,
                        (false, false),
                        Focus {
                            focused: setup.focused_field.as_deref() == Some("self_hosted_url"),
                            set: |h: &mut H, on| {
                                if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                    st.focused_field = on.then(|| "self_hosted_url".to_owned());
                                }
                            },
                        },
                        p,
                        t,
                    )
                    .w_full(),
                    FieldLayout::Vertical,
                    look,
                ));
            }
        }
        let mut details = col().w_full().gap(12.0).child(field(
            "mcp-preset-name-field",
            "Name",
            None,
            input(
                "mcp-preset-name",
                "Name",
                &setup.name,
                |h: &mut H| &mut h.settings_ui_mut().mcp.setup.as_mut().expect("setup").name,
                &preset.name,
                (false, false),
                Focus {
                    focused: setup.focused_field.as_deref() == Some("name"),
                    set: |h: &mut H, on| {
                        if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                            st.focused_field = on.then(|| "name".to_owned());
                        }
                    },
                },
                p,
                t,
            )
            .w_full(),
            FieldLayout::Split,
            look,
        ));
        if !is_self_hosted_mode {
            details = details.child(field(
                "mcp-preset-url-field",
                "Server address",
                Some(if preset.local { "Runs on this device." } else { "The URL where this MCP server is available." }),
                input(
                    "mcp-preset-url",
                    "Server address",
                    &setup.url,
                    |h: &mut H| &mut h.settings_ui_mut().mcp.setup.as_mut().expect("setup").url,
                    preset.url.as_deref().unwrap_or(""),
                    (false, false),
                    Focus {
                        focused: setup.focused_field.as_deref() == Some("url"),
                        set: |h: &mut H, on| {
                            if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                st.focused_field = on.then(|| "url".to_owned());
                            }
                        },
                    },
                    p,
                    t,
                )
                .w_full(),
                FieldLayout::Split,
                look,
            ));
        }
        body = body.child(disclosure(
            "mcp-preset-details",
            "Connection details",
            setup.details_open,
            details,
            |h: &mut H| {
                if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                    st.details_open = !st.details_open;
                }
            },
            p,
            t,
        ));

        match &preset.auth {
            McpPresetAuth::None => {
                body = body.child(field(
                    "mcp-preset-before-field",
                    "Before you connect",
                    Some(&format!(
                        "{} runs on this device and needs no sign-in. Start it, then test the connection.",
                        preset.name
                    )),
                    el(),
                    FieldLayout::Vertical,
                    look,
                ));
            }
            McpPresetAuth::ApiKey { key_label, key_help_url, .. } => {
                let active_key_label = if is_self_hosted_mode {
                    preset.self_hosted.as_ref().and_then(|sh| sh.self_hosted_key_label.as_deref()).unwrap_or(key_label)
                } else {
                    preset.self_hosted.as_ref().and_then(|sh| sh.cloud_key_label.as_deref()).unwrap_or(key_label)
                };
                let key_placeholder = if has_key_for_draft {
                    "••••••••  (saved — paste to replace)"
                } else if is_self_hosted_mode {
                    preset
                        .self_hosted
                        .as_ref()
                        .and_then(|sh| sh.self_hosted_key_placeholder.as_deref())
                        .unwrap_or("Paste your API key")
                } else {
                    preset
                        .self_hosted
                        .as_ref()
                        .and_then(|sh| sh.cloud_key_placeholder.as_deref())
                        .unwrap_or("Paste your API key")
                };
                let key_desc = if has_key_for_draft {
                    "Saved encrypted on this device. Paste a new key to replace it."
                } else if setup.has_key {
                    "Enter the API key for this server address. Saving replaces the key stored for the previous address."
                } else {
                    "Stored encrypted on this device, never in the app configuration."
                };
                let mut key_col = col().w_full().gap(6.0).child(input(
                    "mcp-preset-api-key",
                    active_key_label,
                    &setup.api_key,
                    |h: &mut H| &mut h.settings_ui_mut().mcp.setup.as_mut().expect("setup").api_key,
                    key_placeholder,
                    (false, false),
                    Focus {
                        focused: setup.focused_field.as_deref() == Some("api_key"),
                        set: |h: &mut H, on| {
                            if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                st.focused_field = on.then(|| "api_key".to_owned());
                            }
                        },
                    },
                    p,
                    t,
                ));
                let active_key_help: Option<(String, String)> = if is_self_hosted_mode
                    && let Some(sh) = &preset.self_hosted
                    && let Some(url) = &sh.self_hosted_key_help_url
                {
                    let label = sh
                        .self_hosted_key_help_label
                        .clone()
                        .unwrap_or_else(|| format!("Get a key from {}", preset.name));
                    Some((url.clone(), label))
                } else {
                    (!key_help_url.is_empty())
                        .then(|| (key_help_url.clone(), format!("Get a key from {}", preset.name)))
                };
                if let Some((help_url, help_label)) = active_key_help {
                    key_col = key_col.child(
                        row().child(
                            Button::new("mcp-preset-key-help", help_label)
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .tint(p.accent_text)
                                .on_press(move |h: &mut H, _tx| {
                                    if let Err(err) = h.open_external(&help_url) {
                                        h.toast_error(&err, None);
                                    }
                                })
                                .build(p, t),
                        ),
                    );
                }
                if has_key_for_draft {
                    key_col = key_col.child(
                        row().child(
                            Button::new("mcp-preset-remove-key", "Remove saved key")
                                .variant(Variant::Transparent)
                                .size(Size::Small)
                                .disabled(setup.saving || setup.testing)
                                .on_press(|h: &mut H, _tx| preset_clear_key(h))
                                .build(p, t),
                        ),
                    );
                }
                body = body.child(field(
                    "mcp-preset-api-key-field",
                    active_key_label,
                    Some(key_desc),
                    key_col,
                    FieldLayout::Vertical,
                    look,
                ));
            }
            McpPresetAuth::OAuth => {
                let description = if setup.authorizing {
                    "Finish signing in in your browser, or cancel.".to_owned()
                } else if setup.needs_sign_in {
                    format!("Your {} sign-in expired or was revoked. Sign in again to reconnect.", preset.name)
                } else if setup.authorized {
                    "Signed in. Re-run to refresh access.".to_owned()
                } else {
                    "Opens your browser to sign in.".to_owned()
                };
                body = body.child(field(
                    "mcp-preset-authorize-field",
                    "Authentication",
                    Some(&description),
                    sign_in_controls(
                        setup.authorizing,
                        setup.authorized,
                        setup.needs_sign_in,
                        setup.has_session,
                        setup.signing_out,
                        setup.saving || setup.testing || setup.toggling || !available || effective_url.is_empty(),
                        |h: &mut H, _tx| preset_authorize(h),
                        |h: &mut H, _tx| {
                            if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                st.cancelled_sign_in = true;
                                st.authorizing = false;
                                let id = st.state.server_id.clone();
                                drop(h.mcp_cancel_authorize(&id));
                            }
                        },
                        |h: &mut H, _tx| {
                            let Some((id, pname)) = h
                                .settings_ui()
                                .mcp
                                .setup
                                .as_ref()
                                .map(|s| (s.state.server_id.clone(), s.state.preset.name.clone()))
                            else {
                                return;
                            };
                            match h.mcp_sign_out(&id) {
                                Ok(()) => {
                                    if let Some(st) = h.settings_ui_mut().mcp.setup.as_mut() {
                                        st.authorized = false;
                                        st.needs_sign_in = false;
                                        st.has_session = false;
                                    }
                                    h.toast_success(&format!("Signed out of {pname}."), None);
                                }
                                Err(err) => h.toast_error(&format!("Couldn’t sign out: {err}"), None),
                            }
                        },
                        look,
                    ),
                    FieldLayout::Vertical,
                    look,
                ));
            }
        }
    }

    let credential_ready =
        mcp_preset_credential_ready(&preset.auth, has_key_for_draft, &setup.api_key.text, setup.authorized);
    let mut test_row = row().gap(8.0).items_center().child(
        Button::new("mcp-preset-test", if setup.testing { "Connecting…" } else { "Test connection" })
            .variant(Variant::Filled)
            .size(Size::Small)
            .disabled(
                setup.saving
                    || setup.testing
                    || setup.authorizing
                    || setup.toggling
                    || !available
                    || (!is_mac_app
                        && (setup.name.text.trim().is_empty() || effective_url.is_empty() || !credential_ready)),
            )
            .on_press(|h: &mut H, _tx| {
                let Some(st) = h.settings_ui().mcp.setup.clone() else { return };
                let draft = st.build();
                let key = match &st.state.preset.auth {
                    McpPresetAuth::ApiKey { .. } if !st.api_key.text.trim().is_empty() => Some(st.api_key.text.trim()),
                    _ => None,
                };
                match h.mcp_test_draft(&draft, key) {
                    Ok(status) => {
                        if !status.connected
                            && st.state.preset.transport() == "stdio"
                            && let Some(s) = h.settings_ui_mut().mcp.setup.as_mut()
                        {
                            s.mac_app_test_failed = true;
                        }
                        match format_test_status_toast(&status) {
                            Ok(msg) => h.toast_success(&msg, None),
                            Err(msg) => h.toast_error(&msg, None),
                        }
                    }
                    Err(err) => h.toast_error(&err, None),
                }
            })
            .build(p, t),
    );
    if credential_ready && preset.auth != McpPresetAuth::None {
        test_row = test_row.child(badge("Credentials saved", BadgeColor::Gray, true, p, t));
    }
    body = body.child(field("mcp-preset-test-field", "Test", None, test_row, FieldLayout::Trailing, look));
    if let Some(err) = &setup.connection_error {
        body = body.child(el().role("alert").child(text(err).font(t.small).color(p.status(Tone::Red).ink).wrap()));
    }
    let active_docs_url = if is_self_hosted_mode {
        preset.self_hosted.as_ref().and_then(|sh| sh.self_hosted_docs_url.as_deref()).or(Some(preset.docs_url.as_str()))
    } else {
        preset.self_hosted.as_ref().and_then(|sh| sh.cloud_docs_url.as_deref()).or(Some(preset.docs_url.as_str()))
    };
    if let Some(docs_url) = active_docs_url.filter(|u| !u.is_empty()) {
        let docs_url = docs_url.to_owned();
        body = body.child(
            row().child(
                Button::new("mcp-preset-docs-link", format!("Learn more in the {} docs", preset.name))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .tint(p.text3)
                    .on_press(move |h: &mut H, _tx| {
                        if let Err(err) = h.open_external(&docs_url) {
                            h.toast_error(&err, None);
                        }
                    })
                    .build(p, t),
            ),
        );
    }

    let footer = dialog_footer(
        DialogActions {
            key: MCP_PRESET_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(if setup.saving {
                "Saving…"
            } else if setup.existing.is_some() {
                "Save"
            } else {
                "Connect"
            }),
            confirm_hidden: false,
            confirm_disabled,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| close_preset_setup(h)),
            on_confirm: Box::new(|h: &mut H, tx: &mut Tx| {
                let Some(st) = h.settings_ui().mcp.setup.clone() else { return };
                let was_new = st.existing.is_none();
                let record = st.build();
                let opts =
                    McpSaveOptions { approve_launch: st.state.preset.transport() == "stdio", from_editor: false };
                match h.mcp_save(&record, opts) {
                    McpHostCall::Ready(Ok(_)) => {
                        if let Some(s) = h.settings_ui_mut().mcp.setup.as_mut() {
                            s.confirmed = true;
                        }
                        // `persistKey()`: a pasted key is stored after the record, then cleared.
                        let mut outcome: Result<Option<String>, String> = Ok(None);
                        if matches!(st.state.preset.auth, McpPresetAuth::ApiKey { .. })
                            && !st.api_key.text.trim().is_empty()
                        {
                            match h.mcp_set_preset_key(&st.state.server_id, st.api_key.text.trim()) {
                                Ok(has_key) => {
                                    if let Some(s) = h.settings_ui_mut().mcp.setup.as_mut() {
                                        s.has_key = has_key;
                                        s.api_key = TextEdit::default().secure();
                                    }
                                }
                                Err(err) => outcome = Err(err),
                            }
                        }
                        if outcome.is_ok() && st.enabled {
                            outcome = match h.mcp_status(&record.id) {
                                Ok(status) if status.connected => {
                                    Ok(Some(format!("Connected — {} tools available.", status.tool_count)))
                                }
                                Ok(status) => Err(status.error.unwrap_or_else(|| {
                                    "Saved, but the connection is not ready. Try connecting again.".to_owned()
                                })),
                                Err(err) => Err(err),
                            };
                        }
                        match outcome {
                            Ok(connected) => {
                                if let Some(msg) = connected {
                                    h.toast_success(&msg, None);
                                }
                                close_setup_dialog(h);
                                if was_new {
                                    tx.focus(connector_tile_key(&record.id), true);
                                }
                            }
                            Err(msg) => {
                                if let Some(s) = h.settings_ui_mut().mcp.setup.as_mut() {
                                    s.connection_error = Some(msg.clone());
                                }
                                h.toast_error(&msg, None);
                            }
                        }
                    }
                    McpHostCall::Ready(Err(err)) => {
                        if let Some(s) = h.settings_ui_mut().mcp.setup.as_mut() {
                            s.connection_error = Some(err.clone());
                        }
                        h.toast_error(&err, None);
                    }
                    McpHostCall::Pending => {}
                }
            }),
        },
        &setup.dialog,
        p,
        t,
    );

    dialog(
        DialogFrame {
            key: MCP_PRESET_DIALOG_KEY,
            title: &title,
            description: Some(&preset.tagline),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &setup.dialog,
        body,
        Some(footer),
        |h: &mut H, _tx: &mut Tx| close_preset_setup(h),
        &look.m,
        p,
        t,
    )
}

/// `clearKey()`: removes the saved preset key.
fn preset_clear_key(host: &mut dyn SettingsHost) {
    let Some((id, name)) =
        host.settings_ui().mcp.setup.as_ref().map(|s| (s.state.server_id.clone(), s.state.preset.name.clone()))
    else {
        return;
    };
    match host.mcp_set_preset_key(&id, "") {
        Ok(_) => {
            if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
                s.has_key = false;
                s.api_key = TextEdit::default().secure();
            }
            host.toast_success(&format!("Removed the saved {name} key."), None);
        }
        Err(err) => host.toast_error(&err, None),
    }
}

fn preset_authorize(host: &mut dyn SettingsHost) {
    let Some(st) = host.settings_ui().mcp.setup.clone() else { return };
    let address = st.effective_url();
    let record = match (&st.existing, st.stored_for_sign_in) {
        (Some(existing), false) => McpServer { url: Some(address.clone()), ..existing.clone() },
        _ => st.build(),
    };
    let need_save = st.existing.is_none()
        || st.stored_for_sign_in
        || st.existing.as_ref().and_then(|s| s.url.as_deref()) != Some(address.as_str());
    if need_save {
        if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
            s.authorizing = true;
            s.sign_in_save_pending = st.existing.is_none();
        }
        match host.mcp_save(&record, McpSaveOptions::default()) {
            McpHostCall::Ready(Ok(_)) => {
                if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
                    s.sign_in_save_pending = false;
                    if st.existing.is_none() {
                        s.stored_for_sign_in = true;
                    }
                }
            }
            McpHostCall::Ready(Err(err)) => {
                if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
                    s.sign_in_save_pending = false;
                    s.authorizing = false;
                }
                host.toast_error(&err, None);
                return;
            }
            McpHostCall::Pending => return,
        }
    } else if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
        s.authorizing = true;
    }
    match host.mcp_authorize(&record) {
        McpHostCall::Ready(res) => finish_preset_authorize(host, res),
        McpHostCall::Pending => {}
    }
}

/// Settles an async `mcp:authorize` on the preset setup dialog.
pub fn finish_preset_authorize(host: &mut dyn SettingsHost, result: Result<McpAuthorizeResult, String>) {
    let closed_or_cancelled = host.settings_ui().mcp.setup.as_ref().is_none_or(|s| s.closed || s.cancelled_sign_in);
    let preset_name = host.settings_ui().mcp.setup.as_ref().map(|s| s.state.preset.name.clone()).unwrap_or_default();
    match result {
        Ok(res) if !closed_or_cancelled => {
            if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
                s.authorizing = false;
                s.authorized = true;
                s.needs_sign_in = false;
                s.has_session = true;
            }
            if let Some(conn_err) = res.connection_error {
                host.toast_error(&format!("Signed in to {preset_name}, but connecting failed: {conn_err}"), None);
            } else {
                host.toast_success(&format!("Authorized — you're signed in to {preset_name}."), None);
            }
        }
        Err(err) if !closed_or_cancelled => {
            if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
                s.authorizing = false;
            }
            host.toast_error(&err, None);
        }
        _ => {
            if let Some(s) = host.settings_ui_mut().mcp.setup.as_mut() {
                s.authorizing = false;
            }
        }
    }
}

fn close_preset_setup(host: &mut dyn SettingsHost) {
    let cleanup = close_setup_dialog(host).map(|mut st| {
        st.closed = true;
        let pending = st.sign_in_save_pending;
        (st.authorizing, st.stored_for_sign_in && !st.confirmed && !pending, st.state.server_id, pending)
    });
    if let Some((was_auth, should_discard, id, pending)) = cleanup {
        if pending {
            host.settings_ui_mut().mcp.pending_discard.insert(id.clone());
        }
        if was_auth {
            drop(host.mcp_cancel_authorize(&id));
        }
        if should_discard {
            drop(host.mcp_remove(&id));
        }
    }
}

fn remove_dialog<H: SettingsHost + 'static>(host: &H, removing: &McpRemoveState, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let name = if removing.server.name.is_empty() { "Untitled connector" } else { &removing.server.name };
    let deps = host.mcp_dependents(&removing.server.id);
    let mut body = col()
        .w_full()
        .gap(8.0)
        .child(text(format!("“{name}” will be disconnected and removed.")).font(t.small).color(p.text2).wrap());
    if let Some(note) =
        dependents_note_text(&deps, "They will stop running with it until you choose another connector.")
    {
        body = body.child(el().role("note").child(text(note).font(t.small).color(p.text2).wrap()));
    }
    if let Some(err) = &removing.error {
        body = body.child(
            el().role("alert")
                .child(text(format!("Couldn’t remove it: {err}")).font(t.small).color(p.status(Tone::Red).ink).wrap()),
        );
    }
    let confirm_label = if removing.busy {
        "Removing…"
    } else if removing.error.is_some() {
        "Try again"
    } else {
        "Remove"
    };
    let footer = dialog_footer(
        DialogActions {
            key: MCP_REMOVE_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some(confirm_label),
            confirm_hidden: false,
            confirm_disabled: removing.busy,
            confirm_destructive: true,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                drop(close_remove_dialog(h));
            }),
            on_confirm: Box::new(|h: &mut H, tx: &mut Tx| {
                let Some(id) = h.settings_ui().mcp.removing.as_ref().map(|r| r.server.id.clone()) else { return };
                match h.mcp_remove(&id) {
                    Ok(()) => {
                        drop(close_remove_dialog(h));
                        if h.settings_ui().mcp.detail_id.as_deref() == Some(id.as_str()) {
                            h.settings_ui_mut().mcp.close_detail();
                            tx.focus("settings-page-heading", false);
                        }
                    }
                    Err(err) => {
                        if let Some(r) = h.settings_ui_mut().mcp.removing.as_mut() {
                            r.error = Some(err);
                        }
                    }
                }
            }),
        },
        &removing.dialog,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: MCP_REMOVE_DIALOG_KEY,
            title: "Remove this connector?",
            description: None,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &removing.dialog,
        Some(body),
        footer,
        |h: &mut H, _tx: &mut Tx| {
            drop(close_remove_dialog(h));
        },
        &look.m,
        p,
        t,
    )
}

fn disable_dialog<H: SettingsHost + 'static>(host: &H, disabling: &McpDisableState, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let name = if disabling.server.name.is_empty() { "Untitled connector" } else { &disabling.server.name };
    let mut body = col().w_full().gap(8.0).child(
        text(format!("The assistant stops using “{name}” until you turn it on again."))
            .font(t.small)
            .color(p.text2)
            .wrap(),
    );
    if let Some(note) = dependents_note_text(&disabling.dependents, "They cannot use it while it is off.") {
        body = body.child(el().role("note").child(text(note).font(t.small).color(p.text2).wrap()));
    }
    let footer = dialog_footer(
        DialogActions {
            key: MCP_DISABLE_DIALOG_KEY,
            cancel_label: Some("Cancel"),
            confirm_label: Some("Turn off"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|h: &mut H, _tx: &mut Tx| {
                drop(close_disable_dialog(h));
            }),
            on_confirm: Box::new(|h: &mut H, _tx: &mut Tx| {
                let Some(server) = close_disable_dialog(h).map(|d| d.server) else { return };
                toggle_server(h, server, false, true);
            }),
        },
        &disabling.dialog,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: MCP_DISABLE_DIALOG_KEY,
            title: "Turn off this connector?",
            description: None,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &disabling.dialog,
        Some(body),
        footer,
        |h: &mut H, _tx: &mut Tx| {
            drop(close_disable_dialog(h));
        },
        &look.m,
        p,
        t,
    )
}

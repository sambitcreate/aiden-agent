//! Settings → Connections → Control other devices (`peer-hosts-settings.tsx` and
//! `peer-add-device-sheet.tsx`).

use aiden_peer::hosts::peer_connections::{
    PeerConnectionTone, PeerPairingOutcomeCopy, mint_peer_pairing_attempt_id, peer_discovered_rows,
    peer_host_presentation, peer_local_name_error, peer_pairing_outcome_copy,
};
use aiden_peer::routes::{PeerRouteKind, PeerRouteOrigin};
use aiden_peer::types::{PeerHostStatus, PeerHostView, PeerPairingProgress, PeerPairingResult, PeerSupervisorState};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Density, Focus, field_error, input, textarea};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    SubmitOnEnter, alert_dialog, dialog, dialog_footer, dialog_footer_explained, dialog_submitting, menu, menu_trigger,
};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::components::skeleton::pulsing;
use aiden_ui::components::text::{BadgeColor, badge, empty_state};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, el, icon, row, text};

use crate::remote_access::request_sheet::match_code_text;
use crate::remote_access::{format_countdown, local_computer_noun, pairing_request_seconds_left};
use crate::subagents::error_message;
use crate::widgets::{field, settings_group};
use crate::{Look, SettingsHost};

pub const PEER_HOSTS_PAGE_KEY: &str = "settings-peer-hosts-page";
pub const PEER_ADD_DEVICE_BTN_KEY: &str = "peer-add-device";
pub const PEER_ADD_SHEET_KEY: &str = "peer-add-device-sheet";
pub const PEER_SETUP_ADDRESS_KEY: &str = "peer-setup-address";
pub const PEER_SETUP_CODE_KEY: &str = "peer-setup-code";
pub const PEER_LINK_INPUT_KEY: &str = "peer-pairing-link-input";
pub const PEER_RENAME_INPUT_KEY: &str = "peer-rename-input";

/// Picked discovered device for setup-code pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedPeerDevice {
    pub id: String,
    pub name: String,
}

/// Which step of the Add device sheet is currently displayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerAddDeviceStep {
    Choose,
    Setup { device: Option<PickedPeerDevice> },
    Link,
    Waiting { attempt_id: String, method: String, name: Option<String>, progress: Option<PeerPairingProgress> },
    Paired { host: PeerHostView },
    Failed { copy: PeerPairingOutcomeCopy, retry: PeerAddRetryTarget },
}

/// Where the Back button on a failed pairing attempt returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerAddRetryTarget {
    Choose,
    Setup { device: Option<PickedPeerDevice> },
    Link,
}

/// Transient UI state for Settings → Connections → Control other devices.
#[derive(Debug, Clone)]
pub struct PeerHostsUi {
    /// Active Add device / Re-pair sheet (`None` when closed).
    pub add_sheet: Option<PeerAddDeviceStep>,
    pub replace_host: Option<PickedPeerDevice>,
    pub add_dialog: DialogState,
    pub setup_address: TextEdit,
    pub setup_address_focused: bool,
    pub setup_code: TextEdit,
    pub setup_code_focused: bool,
    pub pairing_link: TextEdit,
    pub pairing_link_focused: bool,
    /// Open row "..." menu for a host id.
    pub open_menu_host_id: Option<String>,
    pub menu_highlight: Option<usize>,
    /// Active Rename dialog.
    pub renaming: Option<PeerHostView>,
    pub rename_dialog: DialogState,
    pub rename_draft: TextEdit,
    pub rename_focused: bool,
    /// The name whose save failed and why; editing the name hides it.
    pub rename_error: Option<(String, String)>,
    /// Active Forget alert dialog.
    pub forgetting: Option<PeerHostView>,
    pub forget_dialog: DialogState,
    /// Active busy host id.
    pub busy_host_id: Option<String>,
    /// Active route removal dialog `(host, route_id)`.
    pub removing_route: Option<(PeerHostView, String)>,
    pub remove_route_dialog: DialogState,
    /// The pairing attempt on screen and where its failure returns (`attemptRef` in
    /// `peer-add-device-sheet.tsx`); a result for any other attempt is ignored.
    pub pairing_attempt: Option<(String, PeerAddRetryTarget)>,
}

/// One pairing the host runs in the background while the window stays live (TS awaits the
/// `remote:peerPair*` IPC promise).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerPairBegin {
    /// `pairRequest(attemptId, deviceId, replaceHostId)`.
    Request { device_id: String, replace_host_id: Option<String> },
    /// `pairSetupCode(attemptId, { deviceId, code } | { address, code }, replaceHostId)`.
    SetupCode { device_id: Option<String>, address: Option<String>, code: String, replace_host_id: Option<String> },
    /// `pairLink(attemptId, link, replaceHostId)`.
    Link { link: String, replace_host_id: Option<String> },
}

/// What a background pairing reports back to the sheet.
#[derive(Debug, Clone, PartialEq)]
pub enum PeerPairingEvent {
    /// `remote:peer-pairing-progress`: the match code to compare and its expiry.
    Progress(PeerPairingProgress),
    /// The attempt settled.
    Finished { attempt_id: String, result: PeerPairingResult },
}

/// Applies a background pairing event to the open sheet (`onPairingProgress` and the `run`
/// promise's `.then`). Events for an attempt that is no longer on screen are dropped.
pub fn apply_peer_pairing_event(host: &mut dyn SettingsHost, event: PeerPairingEvent) {
    match event {
        PeerPairingEvent::Progress(progress) => {
            if let Some(PeerAddDeviceStep::Waiting { attempt_id, progress: slot, .. }) =
                host.settings_ui_mut().remote.peers.add_sheet.as_mut()
                && *attempt_id == progress.attempt_id
            {
                *slot = Some(progress);
            }
        }
        PeerPairingEvent::Finished { attempt_id, result } => {
            let ui = &mut host.settings_ui_mut().remote.peers;
            let Some((current, retry)) = ui.pairing_attempt.take() else {
                return;
            };
            if current != attempt_id {
                ui.pairing_attempt = Some((current, retry));
                return;
            }
            host.peer_hosts_refresh();
            apply_pairing_result(host, result, retry);
        }
    }
}

/// `run(method, name, retry, start)`: shows the waiting step, then starts the attempt in the
/// background; a host without background pairing settles it at once.
fn run_pairing(
    host: &mut dyn SettingsHost,
    method: &str,
    name: Option<String>,
    retry: PeerAddRetryTarget,
    begin: PeerPairBegin,
) {
    let attempt_id = mint_peer_pairing_attempt_id();
    {
        let ui = &mut host.settings_ui_mut().remote.peers;
        ui.pairing_attempt = Some((attempt_id.clone(), retry.clone()));
        ui.add_sheet = Some(PeerAddDeviceStep::Waiting {
            attempt_id: attempt_id.clone(),
            method: method.to_owned(),
            name,
            progress: None,
        });
    }
    if host.peer_pair_begin(begin.clone(), &attempt_id) {
        return;
    }
    let result = match begin {
        PeerPairBegin::Request { device_id, replace_host_id } => {
            host.peer_pair_request(&device_id, replace_host_id.as_deref(), &attempt_id)
        }
        PeerPairBegin::SetupCode { device_id, address, code, replace_host_id } => host.peer_pair_setup_code(
            address.as_deref(),
            device_id.as_deref(),
            &code,
            replace_host_id.as_deref(),
            &attempt_id,
        ),
        PeerPairBegin::Link { link, replace_host_id } => {
            host.peer_pair_link(&link, replace_host_id.as_deref(), &attempt_id)
        }
    };
    apply_peer_pairing_event(host, PeerPairingEvent::Finished { attempt_id, result });
}

impl Default for PeerHostsUi {
    fn default() -> Self {
        Self {
            add_sheet: None,
            replace_host: None,
            add_dialog: DialogState::default(),
            setup_address: TextEdit::new(""),
            setup_address_focused: false,
            setup_code: TextEdit::new(""),
            setup_code_focused: false,
            pairing_link: TextEdit::new(""),
            pairing_link_focused: false,
            open_menu_host_id: None,
            menu_highlight: None,
            renaming: None,
            rename_dialog: DialogState::default(),
            rename_draft: TextEdit::new(""),
            rename_focused: false,
            rename_error: None,
            forgetting: None,
            forget_dialog: DialogState::default(),
            busy_host_id: None,
            removing_route: None,
            remove_route_dialog: DialogState::default(),
            pairing_attempt: None,
        }
    }
}

fn tone_to_badge(tone: PeerConnectionTone) -> BadgeColor {
    match tone {
        PeerConnectionTone::Gray => BadgeColor::Gray,
        PeerConnectionTone::Blue => BadgeColor::Blue,
        PeerConnectionTone::Green => BadgeColor::Green,
        PeerConnectionTone::Warning => BadgeColor::Warning,
        PeerConnectionTone::Red => BadgeColor::Red,
    }
}

fn open_add_sheet(host: &mut dyn SettingsHost, replace: Option<PickedPeerDevice>) {
    {
        let ui = &mut host.settings_ui_mut().remote.peers;
        ui.replace_host = replace;
        ui.add_sheet = Some(PeerAddDeviceStep::Choose);
        ui.add_dialog.open = true;
        ui.setup_address = TextEdit::new("");
        ui.setup_code = TextEdit::new("");
        ui.pairing_link = TextEdit::new("");
    }
    host.peer_hosts_refresh_discovery();
}

/// Closes whichever dialog is open; a pairing that waits for the other computer is cancelled.
pub(crate) fn close_dialogs(host: &mut dyn SettingsHost) {
    if host.settings_ui().remote.peers.add_sheet.is_some() {
        close_add_sheet(host);
    }
    close_rename(host);
    close_forget(host);
    close_remove_route(host);
}

fn close_add_sheet(host: &mut dyn SettingsHost) {
    let cancel_id = {
        let ui = &mut host.settings_ui_mut().remote.peers;
        let id = match &ui.add_sheet {
            Some(PeerAddDeviceStep::Waiting { attempt_id, .. }) => Some(attempt_id.clone()),
            _ => None,
        };
        ui.add_sheet = None;
        ui.replace_host = None;
        ui.add_dialog.open = false;
        ui.pairing_attempt = None;
        id
    };
    if let Some(id) = cancel_id {
        host.peer_pair_cancel(&id);
    }
    host.peer_hosts_stop_discovery();
}

fn apply_pairing_result(host: &mut dyn SettingsHost, result: PeerPairingResult, retry: PeerAddRetryTarget) {
    match result {
        PeerPairingResult::Ok { host: paired, .. } => {
            host.settings_ui_mut().remote.peers.add_sheet = Some(PeerAddDeviceStep::Paired { host: paired });
            host.peer_hosts_refresh();
        }
        PeerPairingResult::Err { outcome, .. } => {
            if let Some(copy) = peer_pairing_outcome_copy(&outcome) {
                host.settings_ui_mut().remote.peers.add_sheet = Some(PeerAddDeviceStep::Failed { copy, retry });
            } else {
                host.settings_ui_mut().remote.peers.add_sheet = Some(match retry {
                    PeerAddRetryTarget::Choose => PeerAddDeviceStep::Choose,
                    PeerAddRetryTarget::Setup { device } => PeerAddDeviceStep::Setup { device },
                    PeerAddRetryTarget::Link => PeerAddDeviceStep::Link,
                });
            }
        }
    }
}

/// `act(hostId, work, fallback)`: says why a change to a paired computer failed.
fn settle(host: &mut dyn SettingsHost, done: Result<(), String>, fallback: &str) -> bool {
    if let Err(err) = &done {
        host.toast_error(&error_message(err, fallback), None);
    }
    done.is_ok()
}

fn peer_host_row<H: SettingsHost + 'static>(
    host: &H,
    peer: &PeerHostView,
    status: Option<&PeerHostStatus>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().remote.peers;
    let now_ms = host.remote_now_ms();
    let busy = ui.busy_host_id.as_deref() == Some(peer.id.as_str());
    let menu_open = ui.open_menu_host_id.as_deref() == Some(peer.id.as_str());
    let pres = peer_host_presentation(peer, status, now_ms);
    let mut info =
        col().min_w(0.0).grow(1.0).gap(2.0).child(text(peer.name.clone()).font(t.small_strong).color(p.text).wrap());
    if let Some(kind) = peer.active_route_kind {
        let connected = status.is_some_and(|s| matches!(s.state, PeerSupervisorState::Connected { .. }));
        let prefix = if connected { "Connected via" } else { "Last route:" };
        let route_label = if kind == PeerRouteKind::Lan { "Local network" } else { "Tailscale" };
        let count_suffix = match peer.routes.as_ref().map(Vec::len).unwrap_or(0) {
            0 => String::new(),
            1 => " · 1 route".to_owned(),
            n => format!(" · {n} routes"),
        };
        info = info.child(text(format!("{prefix} {route_label}{count_suffix}")).font(t.small).color(p.text2).wrap());
    }
    if let Some(at) = status.and_then(|s| s.last_synced_at) {
        let when = aiden_limits::dates::short_date_time(at, host.settings_utc_offset_ms(at));
        info = info.child(text(format!("Last synced {when}")).font(t.small).color(p.text2).wrap());
    }
    if let Some(detail) = pres.detail {
        info = info.child(text(detail).font(t.small).color(p.text2).wrap());
    }

    let host_id = peer.id.clone();
    let host_name = peer.name.clone();
    let next_enabled = !peer.enabled;

    let mut actions = row().items_center().gap(8.0).child(badge(pres.label, tone_to_badge(pres.tone), false, p, t));

    if pres.needs_repair {
        let id = host_id.clone();
        let name = host_name.clone();
        actions = actions.child(
            Button::<H>::new(format!("peer-repair-{id}"), "Re-pair")
                .aria_label(format!("Re-pair {name}"))
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(busy)
                .on_press(move |h: &mut H, _| {
                    open_add_sheet(h, Some(PickedPeerDevice { id: id.clone(), name: name.clone() }))
                })
                .build(p, t),
        );
    } else if pres.can_reconnect {
        let id = host_id.clone();
        actions = actions.child(
            Button::<H>::new(format!("peer-reconnect-{id}"), "Reconnect")
                .aria_label(format!("Reconnect {host_name}"))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ROTATE_CW)
                .disabled(busy)
                .on_press(move |h: &mut H, _| {
                    let done = h.peer_host_reconnect(&id);
                    settle(h, done, "Couldn't reconnect.");
                })
                .build(p, t),
        );
    }

    let id_for_sw = host_id.clone();
    let sw_key = format!("peer-enable-{id_for_sw}");
    let sw_label = format!("Control {host_name}");
    let mut sw = switch(
        &sw_key,
        &sw_label,
        peer.enabled,
        move |h: &mut H| {
            let done = h.peer_host_set_enabled(&id_for_sw, next_enabled);
            settle(h, done, "Couldn't change this connection.");
        },
        p,
    );
    if busy {
        sw = sw.disabled(true).opacity(0.45);
    }
    actions = actions.child(sw);

    // "..." menu trigger + menu
    let trigger_key = format!("peer-more-trigger-{host_id}");
    let id_for_toggle = host_id.clone();
    let more_btn = menu_trigger(
        Button::<H>::new(trigger_key.clone(), format!("More for {host_name}"))
            .variant(Variant::Transparent)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .on_press(move |h: &mut H, _| {
                let ui = &mut h.settings_ui_mut().remote.peers;
                ui.menu_highlight = None;
                let cur = &mut ui.open_menu_host_id;
                if cur.as_deref() == Some(id_for_toggle.as_str()) {
                    *cur = None;
                } else {
                    *cur = Some(id_for_toggle.clone());
                }
            })
            .build(p, t),
        menu_open,
    );
    actions = actions.child(more_btn);

    let mut row_el = row()
        .key(format!("peer-host-row-{host_id}"))
        .w_full()
        .items_center()
        .gap(12.0)
        .padding(16.0)
        .child(icon(&aiden_icons::lucide::LAPTOP, 16.0).color(p.text2))
        .child(info)
        .child(actions);

    if menu_open {
        let mut entries: Vec<MenuEntry> = vec![
            MenuEntry::Item(MenuItem::new("rename", "Rename locally…")),
            MenuEntry::Item(MenuItem::new("repair", "Re-pair…")),
        ];
        if let Some(routes) = &peer.routes {
            for r in routes.iter().filter(|r| r.origin == PeerRouteOrigin::Learned) {
                let kind_label = if r.kind == PeerRouteKind::Lan { "local network" } else { "Tailscale" };
                let active_suffix = if r.active { " (active)" } else { "" };
                let item_id = format!("route:{}", r.id);
                let item_label = format!("Remove learned {kind_label} route{active_suffix}…");
                entries.push(MenuEntry::Item(MenuItem { disabled: busy, ..MenuItem::new(&item_id, &item_label) }));
            }
        }
        if peer.has_suppressed_routes == Some(true) {
            entries.push(MenuEntry::Item(MenuItem::new("restore_routes", "Restore learned routes")));
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Item(MenuItem::new("forget", "Forget…")));

        let peer_clone = peer.clone();
        let menu_key = format!("peer-host-menu-{host_id}");
        let menu_el = menu(
            &menu_key,
            &trigger_key,
            &entries,
            ui.menu_highlight,
            MenuHandlers {
                select: std::rc::Rc::new(move |h: &mut H, id: &str, tx: &mut Tx| {
                    h.settings_ui_mut().remote.peers.open_menu_host_id = None;
                    if id == "rename" {
                        let ui = &mut h.settings_ui_mut().remote.peers;
                        ui.rename_draft = TextEdit::new(&peer_clone.name);
                        ui.rename_error = None;
                        ui.renaming = Some(peer_clone.clone());
                        ui.rename_dialog.open = true;
                        tx.focus(PEER_RENAME_INPUT_KEY, false);
                    } else if id == "repair" {
                        open_add_sheet(
                            h,
                            Some(PickedPeerDevice { id: peer_clone.id.clone(), name: peer_clone.name.clone() }),
                        );
                    } else if id == "restore_routes" {
                        let done = h.peer_host_restore_routes(&peer_clone.id);
                        settle(h, done, "Couldn't restore routes.");
                    } else if let Some(route_id) = id.strip_prefix("route:") {
                        let ui = &mut h.settings_ui_mut().remote.peers;
                        ui.removing_route = Some((peer_clone.clone(), route_id.to_owned()));
                        ui.remove_route_dialog.open = true;
                    } else if id == "forget" {
                        let ui = &mut h.settings_ui_mut().remote.peers;
                        ui.forgetting = Some(peer_clone.clone());
                        ui.forget_dialog.open = true;
                    }
                }),
                dismiss: Box::new(|h: &mut H, _tx: &mut Tx| {
                    h.settings_ui_mut().remote.peers.open_menu_host_id = None;
                }),
                highlight: std::rc::Rc::new(|h: &mut H, idx: Option<usize>| {
                    h.settings_ui_mut().remote.peers.menu_highlight = idx;
                }),
            },
            &look.m,
            p,
            t,
        );
        row_el = row_el.child(menu_el);
    }

    row_el
}

fn add_device_sheet<H: SettingsHost + 'static>(host: &H, step: &PeerAddDeviceStep, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().remote.peers;
    let replace = ui.replace_host.as_ref();
    let title = match step {
        // `peerAddDeviceTitle(step, replaceName)`.
        PeerAddDeviceStep::Setup { .. } => "Enter setup code".to_owned(),
        PeerAddDeviceStep::Link => "Paste pairing link".to_owned(),
        PeerAddDeviceStep::Waiting { progress, .. } => {
            if progress.is_some() { "Compare codes" } else { "Pairing…" }.to_owned()
        }
        PeerAddDeviceStep::Paired { .. } => "Paired".to_owned(),
        PeerAddDeviceStep::Choose | PeerAddDeviceStep::Failed { .. } => {
            replace.map(|r| format!("Re-pair {}", r.name)).unwrap_or_else(|| "Add device".to_owned())
        }
    };
    let description = matches!(step, PeerAddDeviceStep::Choose).then(|| match replace {
        Some(r) => format!("Pair with {} again to restore access. Its name on this device stays the same.", r.name),
        None => {
            "Control another computer running Aiden from this one. It approves the request, or shows you a setup code."
                .to_owned()
        }
    });
    let cancel_label = match step {
        PeerAddDeviceStep::Waiting { .. } => "Cancel",
        PeerAddDeviceStep::Paired { .. } => "Done",
        _ => "Close",
    };

    let body: El = match step {
        PeerAddDeviceStep::Choose => {
            let discovery = host.peer_hosts_discovery();
            let rows = peer_discovered_rows(&discovery.devices, replace.map(|r| r.id.as_str()));
            let heading = if replace.is_some() { "Find it again" } else { "Computers running Aiden" };
            let mut header = row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(text(heading).font(t.small_strong).color(p.text2));
            let mut right = row().items_center().gap(6.0);
            if discovery.scanning {
                right = right.child(
                    row()
                        .role("status")
                        .items_center()
                        .gap(6.0)
                        .child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 14.0).color(p.text2))
                        .child(text("Searching…").font(t.small).color(p.text2)),
                );
            }
            right = right.child(
                Button::<H>::new("peer-search-again", "Search again")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::ROTATE_CW)
                    .icon_only()
                    .disabled(discovery.scanning)
                    .on_press(|h: &mut H, _| h.peer_hosts_refresh_discovery())
                    .build(p, t),
            );
            header = header.child(right);

            let list_el = if rows.is_empty() {
                let mut empty = col()
                    .w_full()
                    .items_center()
                    .gap(4.0)
                    .radius(RADII.card)
                    .fill(p.well)
                    .px(16.0)
                    .py(20.0)
                    .child(
                        text(if discovery.scanning { "Looking on your network and tailnet" } else { "No computers found" })
                            .font(t.small_strong)
                            .color(p.text),
                    )
                    .child(
                        text("Open Aiden on the other computer. It must be on the same network or the same Tailscale tailnet. You can also pair with a setup code.")
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                    );
                if !discovery.scanning
                    && let Some(ts) = &discovery.tailscale
                {
                    let msg = match ts.reason.as_str() {
                        "timed-out" => "Tailscale didn't respond in time. Check it and search again.",
                        "invalid-response" => {
                            "Tailscale returned an unreadable device list. Check it and search again."
                        }
                        _ => "Aiden couldn't read Tailscale's device list. Check it and search again.",
                    };
                    empty = empty.child(
                        row()
                            .role("status")
                            .items_center()
                            .gap(6.0)
                            .mt(8.0)
                            .child(icon(&aiden_icons::lucide::TRIANGLE_ALERT, 14.0).color(p.status(Tone::Warning).ink))
                            .child(text(msg).font(t.small).color(p.text2).wrap()),
                    );
                }
                empty
            } else {
                let mut ul = col()
                    .key("peer-discovered-list")
                    .role("list")
                    .label("Discovered computers")
                    .w_full()
                    .radius(RADII.card)
                    .fill(p.well);
                for (idx, item) in rows.into_iter().enumerate() {
                    let dev_icon = if item.device.platform.as_deref() == Some("linux") {
                        &aiden_icons::lucide::MONITOR
                    } else {
                        &aiden_icons::lucide::LAPTOP
                    };
                    let mut r = row()
                        .key(format!("peer-discovered-{}", item.device.id))
                        .w_full()
                        .items_center()
                        .gap(12.0)
                        .px(16.0)
                        .py(12.0)
                        .child(icon(dev_icon, 16.0).color(p.text2))
                        .child(
                            col()
                                .min_w(0.0)
                                .grow(1.0)
                                .child(text(item.device.name.clone()).font(t.small_strong).color(p.text).wrap())
                                .child(text(item.note).font(t.small).color(p.text2).wrap()),
                        );
                    if idx > 0 {
                        r = r.border_sides([1.0, 0.0, 0.0, 0.0], p.separator);
                    }
                    if !item.connect && !item.setup_code {
                        r = r.child(badge("Paired", BadgeColor::Gray, false, p, t));
                    }
                    if item.setup_code {
                        let picked = PickedPeerDevice { id: item.device.id.clone(), name: item.device.name.clone() };
                        let variant = if item.connect { Variant::Transparent } else { Variant::Filled };
                        r = r.child(
                            Button::<H>::new(format!("peer-setup-btn-{}", item.device.id), "Setup code")
                                .variant(variant)
                                .size(Size::Small)
                                .aria_label(format!("Enter setup code for {}", item.device.name))
                                .on_press(move |h: &mut H, tx: &mut Tx| {
                                    let ui = &mut h.settings_ui_mut().remote.peers;
                                    ui.setup_code = TextEdit::new("");
                                    ui.add_sheet = Some(PeerAddDeviceStep::Setup { device: Some(picked.clone()) });
                                    tx.focus(PEER_SETUP_CODE_KEY, false);
                                })
                                .build(p, t),
                        );
                    }
                    if item.connect {
                        let dev_id = item.device.id.clone();
                        let dev_name = item.device.name.clone();
                        r = r.child(
                            Button::<H>::new(format!("peer-connect-btn-{dev_id}"), "Connect")
                                .variant(Variant::Accent)
                                .size(Size::Small)
                                .aria_label(format!("Connect to {dev_name}"))
                                .on_press(move |h: &mut H, _| {
                                    let replace_id =
                                        h.settings_ui().remote.peers.replace_host.as_ref().map(|r| r.id.clone());
                                    run_pairing(
                                        h,
                                        "request",
                                        Some(dev_name.clone()),
                                        PeerAddRetryTarget::Choose,
                                        PeerPairBegin::Request {
                                            device_id: dev_id.clone(),
                                            replace_host_id: replace_id,
                                        },
                                    );
                                })
                                .build(p, t),
                        );
                    }
                    ul = ul.child(r);
                }
                ul
            };

            let footer_actions = row()
                .gap(8.0)
                .child(
                    Button::<H>::new("peer-enter-setup-code", "Enter setup code")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::KEY_ROUND)
                        .on_press(|h: &mut H, tx: &mut Tx| {
                            let ui = &mut h.settings_ui_mut().remote.peers;
                            ui.setup_address = TextEdit::new("");
                            ui.setup_code = TextEdit::new("");
                            ui.add_sheet = Some(PeerAddDeviceStep::Setup { device: None });
                            tx.focus(PEER_SETUP_ADDRESS_KEY, false);
                        })
                        .build(p, t),
                )
                .child(
                    Button::<H>::new("peer-paste-link", "Paste pairing link")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::LINK_2)
                        .on_press(|h: &mut H, tx: &mut Tx| {
                            let ui = &mut h.settings_ui_mut().remote.peers;
                            ui.pairing_link = TextEdit::new("");
                            ui.add_sheet = Some(PeerAddDeviceStep::Link);
                            tx.focus(PEER_LINK_INPUT_KEY, false);
                        })
                        .build(p, t),
                );

            col().w_full().gap(12.0).child(header).child(list_el).child(footer_actions)
        }
        PeerAddDeviceStep::Setup { device } => {
            let target_name = device.as_ref().map(|d| d.name.as_str()).unwrap_or("the other computer");
            let what = if device.is_some() { "setup code" } else { "address and setup code" };
            let ready =
                !ui.setup_code.text.trim().is_empty() && (device.is_some() || !ui.setup_address.text.trim().is_empty());
            let mut form = col().w_full().gap(12.0).child(
                text(format!(
                    "On {target_name}, open Settings → Connections → Control this device and choose Connect a device. Enter the {what} it shows."
                ))
                .font(t.small)
                .color(p.text2)
                .wrap(),
            );
            if device.is_none() {
                form = form.child(
                    col().w_full().gap(6.0).child(text("Computer address").font(t.small_strong).color(p.text)).child(
                        input::<H>(
                            PEER_SETUP_ADDRESS_KEY,
                            "Computer address",
                            &ui.setup_address,
                            |h: &mut H| &mut h.settings_ui_mut().remote.peers.setup_address,
                            "studio-mac.example.ts.net",
                            (false, false),
                            Focus {
                                focused: ui.setup_address_focused,
                                set: |h: &mut H, f: bool| h.settings_ui_mut().remote.peers.setup_address_focused = f,
                            },
                            p,
                            t,
                        ),
                    ),
                );
            }
            form = form.child(
                col().w_full().gap(6.0).child(text("Setup code").font(t.small_strong).color(p.text)).child(input::<H>(
                    PEER_SETUP_CODE_KEY,
                    "Setup code",
                    &ui.setup_code,
                    |h: &mut H| &mut h.settings_ui_mut().remote.peers.setup_code,
                    "ABCD-EFGH-JKLM",
                    (false, false),
                    Focus {
                        focused: ui.setup_code_focused,
                        set: |h: &mut H, f: bool| h.settings_ui_mut().remote.peers.setup_code_focused = f,
                    },
                    p,
                    t,
                )),
            );
            let dev_clone = device.clone();
            form = form.child(
                row()
                    .gap(8.0)
                    .child(
                        Button::<H>::new("peer-setup-back", "Back")
                            .variant(Variant::Filled)
                            .on_press(|h: &mut H, _| {
                                h.settings_ui_mut().remote.peers.add_sheet = Some(PeerAddDeviceStep::Choose);
                            })
                            .build(p, t),
                    )
                    .child(
                        Button::<H>::new("peer-setup-pair", "Pair")
                            .variant(Variant::Accent)
                            .disabled(!ready)
                            .on_press(move |h: &mut H, _| {
                                let (code, address, replace_id, replace_name) = {
                                    let ui = &h.settings_ui().remote.peers;
                                    (
                                        ui.setup_code.text.trim().to_owned(),
                                        ui.setup_address.text.trim().to_owned(),
                                        ui.replace_host.as_ref().map(|r| r.id.clone()),
                                        ui.replace_host.as_ref().map(|r| r.name.clone()),
                                    )
                                };
                                let name = dev_clone.as_ref().map(|d| d.name.clone()).or(replace_name);
                                run_pairing(
                                    h,
                                    "code",
                                    name,
                                    PeerAddRetryTarget::Setup { device: dev_clone.clone() },
                                    PeerPairBegin::SetupCode {
                                        device_id: dev_clone.as_ref().map(|d| d.id.clone()),
                                        address: dev_clone.is_none().then_some(address),
                                        code,
                                        replace_host_id: replace_id,
                                    },
                                );
                            })
                            .build(p, t),
                    ),
            );
            form
        }
        PeerAddDeviceStep::Link => {
            let ready = !ui.pairing_link.text.trim().is_empty();
            col()
                .w_full()
                .gap(12.0)
                .child(col().w_full().gap(6.0).child(text("Pairing link").font(t.small_strong).color(p.text)).child(
                    textarea::<H>(
                        PEER_LINK_INPUT_KEY,
                        "Pairing link",
                        &ui.pairing_link,
                        |h: &mut H| &mut h.settings_ui_mut().remote.peers.pairing_link,
                        "aiden-remote://pair/…",
                        (false, false),
                        Density::Compact,
                        Focus {
                            focused: ui.pairing_link_focused,
                            set: |h: &mut H, f: bool| h.settings_ui_mut().remote.peers.pairing_link_focused = f,
                        },
                        p,
                        t,
                    ),
                ))
                .child(
                    text("A one-time link copied from the other computer. It expires after a few minutes.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                )
                .child(
                    row()
                        .gap(8.0)
                        .child(
                            Button::<H>::new("peer-link-back", "Back")
                                .variant(Variant::Filled)
                                .on_press(|h: &mut H, _| {
                                    h.settings_ui_mut().remote.peers.add_sheet = Some(PeerAddDeviceStep::Choose);
                                })
                                .build(p, t),
                        )
                        .child(
                            Button::<H>::new("peer-link-pair", "Pair")
                                .variant(Variant::Accent)
                                .disabled(!ready)
                                .on_press(|h: &mut H, _| {
                                    let (link, replace_id, replace_name) = {
                                        let ui = &h.settings_ui().remote.peers;
                                        (
                                            ui.pairing_link.text.trim().to_owned(),
                                            ui.replace_host.as_ref().map(|r| r.id.clone()),
                                            ui.replace_host.as_ref().map(|r| r.name.clone()),
                                        )
                                    };
                                    run_pairing(
                                        h,
                                        "link",
                                        replace_name,
                                        PeerAddRetryTarget::Link,
                                        PeerPairBegin::Link { link, replace_host_id: replace_id },
                                    );
                                })
                                .build(p, t),
                        ),
                )
        }
        PeerAddDeviceStep::Waiting { method, name, progress, .. } => {
            let label = name.as_deref().unwrap_or("the other computer");
            if let Some(prog) = progress {
                let secs = pairing_request_seconds_left(&prog.expires_at, host.remote_now_ms());
                col()
                    .w_full()
                    .gap(12.0)
                    .child(
                        col()
                            .w_full()
                            .items_center()
                            .gap(4.0)
                            .radius(RADII.card)
                            .fill(p.well)
                            .padding(16.0)
                            .child(text("Match code").font(t.small).color(p.text2))
                            .child(match_code_text("peer-pairing-match-code", &prog.match_code, look)),
                    )
                    .child(
                        text(format!(
                            "Check that {label} shows this code, then choose Allow there. Don’t allow a request whose code doesn’t match."
                        ))
                        .role("status")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                    )
                    .child(
                        text(format!("Expires in {}", format_countdown(secs)))
                            .role("timer")
                            .font(t.small)
                            .color(p.text2),
                    )
            } else {
                row()
                    .role("status")
                    .w_full()
                    .items_center()
                    .gap(12.0)
                    .radius(RADII.card)
                    .fill(p.well)
                    .padding(16.0)
                    .child(icon(&aiden_icons::lucide::LOADER_CIRCLE, 16.0).color(p.text2))
                    .child(
                        text(if method == "request" {
                            format!("Asking {label}…")
                        } else {
                            format!("Pairing with {label}…")
                        })
                        .font(t.small)
                        .color(p.text),
                    )
            }
        }
        PeerAddDeviceStep::Paired { host: paired } => row()
            .role("status")
            .w_full()
            .items_start()
            .gap(12.0)
            .radius(RADII.card)
            .fill(p.status(Tone::Green).surface)
            .px(16.0)
            .py(16.0)
            .child(icon(&aiden_icons::lucide::CIRCLE_CHECK, 16.0).color(p.status(Tone::Green).ink))
            .child(
                col()
                    .min_w(0.0)
                    .grow(1.0)
                    .child(
                        text(if replace.is_some() {
                            format!("{} is paired again", paired.name)
                        } else {
                            format!("{} is paired", paired.name)
                        })
                        .font(t.small_strong)
                        .color(p.text)
                        .wrap(),
                    )
                    .child(
                        text("Its chats and workspaces appear in the sidebar while it’s connected.")
                            .font(t.small)
                            .color(p.text2)
                            .wrap(),
                    ),
            ),
        PeerAddDeviceStep::Failed { copy, retry } => {
            let retry_clone = retry.clone();
            col()
                .w_full()
                .gap(12.0)
                .child(
                    col()
                        .role("alert")
                        .w_full()
                        .gap(4.0)
                        .radius(RADII.card)
                        .fill(p.status(Tone::Red).surface)
                        .padding(14.0)
                        .child(text(copy.title.clone()).font(t.small_strong).color(p.status(Tone::Red).ink))
                        .child(text(copy.message.clone()).font(t.small).color(p.text).wrap()),
                )
                .child(
                    row().gap(8.0).child(
                        Button::<H>::new("peer-failed-back", "Back")
                            .variant(Variant::Filled)
                            .on_press(move |h: &mut H, tx: &mut Tx| {
                                let next = match retry_clone.clone() {
                                    PeerAddRetryTarget::Choose => PeerAddDeviceStep::Choose,
                                    PeerAddRetryTarget::Setup { device } => {
                                        tx.focus(
                                            if device.is_some() { PEER_SETUP_CODE_KEY } else { PEER_SETUP_ADDRESS_KEY },
                                            false,
                                        );
                                        PeerAddDeviceStep::Setup { device }
                                    }
                                    PeerAddRetryTarget::Link => {
                                        tx.focus(PEER_LINK_INPUT_KEY, false);
                                        PeerAddDeviceStep::Link
                                    }
                                };
                                h.settings_ui_mut().remote.peers.add_sheet = Some(next);
                            })
                            .build(p, t),
                    ),
                )
        }
    };

    // `confirmHidden` + `cancelLabel={waiting ? "Cancel" : paired ? "Done" : "Close"}`.
    let footer = dialog_footer(
        DialogActions {
            key: "peer-add-device-actions",
            cancel_label: Some(cancel_label),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _| close_add_sheet(h)),
            on_confirm: Box::new(|_h: &mut H, _| {}),
        },
        &ui.add_dialog,
        p,
        t,
    );
    dialog(
        DialogFrame {
            key: PEER_ADD_SHEET_KEY,
            title: &title,
            description: description.as_deref(),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width().max(600.0), host.settings_viewport_height()),
        },
        &ui.add_dialog,
        body,
        Some(footer),
        |h: &mut H, _| close_add_sheet(h),
        &look.m,
        p,
        t,
    )
}

/// The page with its dialogs in it, for a window that has no Settings shell.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    body(host, look).children(overlays(host, look))
}

/// The body of Settings → Connections → Control other devices (`PeerHostsSettings`).
pub fn body<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let host_label = local_computer_noun(host.platform());
    let loading = host.peer_hosts_loading();
    let list_res = host.peer_hosts_list();
    let statuses = host.peer_hosts_statuses();

    let add_field = field(
        "peer-add-computer-field",
        "Add a computer",
        Some("Find another computer running Aiden nearby or on your tailnet, or use a setup code."),
        row().justify_end().child(
            Button::<H>::new(PEER_ADD_DEVICE_BTN_KEY, "Add device")
                .variant(Variant::Accent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::PLUS)
                .on_press(|h: &mut H, _| open_add_sheet(h, None))
                .build(p, t),
        ),
        FieldLayout::Split,
        look,
    );

    let mut group_rows: Vec<El> = vec![add_field];
    if loading {
        group_rows.push(
            col()
                .role("status")
                .label("Loading paired computers")
                .gap(10.0)
                .padding(16.0)
                .child(pulsing(el().w(176.0).h(16.0).radius(RADII.xs).fill(p.control)))
                .child(pulsing(el().w(256.0).h(12.0).radius(RADII.xs).fill(p.control.alpha(p.control.a * 0.7)))),
        );
    } else {
        match list_res {
            Err(_) => {
                group_rows.push(
                    row()
                        .role("alert")
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .padding(16.0)
                        .child(
                            text("Couldn't load paired computers. Your saved connections have not been removed.")
                                .font(t.small)
                                .color(p.text)
                                .grow(1.0)
                                .min_w(0.0)
                                .wrap(),
                        )
                        .child(
                            Button::<H>::new("peer-hosts-retry", "Try again")
                                .variant(Variant::Filled)
                                .size(Size::Small)
                                .on_press(|h: &mut H, _| h.peer_hosts_refresh())
                                .build(p, t),
                        ),
                );
            }
            Ok(hosts) if hosts.is_empty() => {
                group_rows.push(empty_state(
                    "No computers yet",
                    Some(format!(
                        "Add another computer running Aiden to use its chats, workspaces and Bots from this {host_label}."
                    )),
                    None,
                    true,
                    p,
                    t,
                ));
            }
            Ok(hosts) => {
                for peer in &hosts {
                    let st = statuses.iter().find(|s| s.host_id == peer.id);
                    group_rows.push(peer_host_row::<H>(host, peer, st, look));
                }
            }
        }
    }

    col()
        .key(PEER_HOSTS_PAGE_KEY)
        .w_full()
        // The footnote sits 12 under the card (`-mt-4` against the group's `mb-7`).
        .child(settings_group("peer-hosts-fieldset", "Paired computers", None, group_rows, look).mb(12.0))
        .child(
            text(format!(
                "The other computer decides what this {host_label} may do, and can remove its access at any time. Nothing here changes who can control this {host_label}."
            ))
            .font(t.small)
            .color(p.text2)
            .px(16.0)
            .mb(28.0)
            .wrap(),
        )
}

/// The page's dialogs. The Settings shell mounts them at its root, so they centre in the window
/// and not in the scrolled content column.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let ui = &host.settings_ui().remote.peers;
    let mut open = Vec::new();
    if let Some(step) = &ui.add_sheet {
        open.push(add_device_sheet(host, step, look));
    }

    if let Some(target) = &ui.renaming {
        open.push(rename_dialog(host, target, look));
    }
    if let Some(target) = &ui.forgetting {
        open.push(forget_dialog(host, target, look));
    }
    if let Some((target, route_id)) = &ui.removing_route {
        open.push(remove_route_dialog(host, target, route_id, look));
    }

    open
}

fn close_rename(host: &mut dyn SettingsHost) {
    let ui = &mut host.settings_ui_mut().remote.peers;
    ui.renaming = None;
    ui.rename_dialog.open = false;
    ui.rename_error = None;
}

/// `RenameDialog`'s `save`: the dialog stays open with the reason when it fails.
fn save_rename(host: &mut dyn SettingsHost) {
    let ui = &host.settings_ui().remote.peers;
    let name = ui.rename_draft.text.clone();
    let Some(id) = ui.renaming.as_ref().map(|target| target.id.clone()) else { return };
    if peer_local_name_error(&name).is_some() {
        return;
    }
    match host.peer_host_rename(&id, &name) {
        Ok(()) => close_rename(host),
        Err(err) => {
            let message = error_message(&err, "Couldn't rename this device.");
            host.settings_ui_mut().remote.peers.rename_error = Some((name, message));
        }
    }
}

fn rename_dialog<H: SettingsHost + 'static>(host: &H, target: &PeerHostView, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().remote.peers;
    let draft = ui.rename_draft.text.as_str();
    let invalid = peer_local_name_error(draft);
    // Editing the name clears the failure of the last attempt.
    let failure = ui.rename_error.as_ref().filter(|(tried, _)| tried == draft).map(|(_, message)| message.as_str());
    let error = failure.or_else(|| invalid.filter(|_| !draft.trim().is_empty()));
    let mut body = col().w_full().gap(8.0).child(input::<H>(
        PEER_RENAME_INPUT_KEY,
        "Local name",
        &ui.rename_draft,
        |h: &mut H| &mut h.settings_ui_mut().remote.peers.rename_draft,
        "",
        (error.is_some(), false),
        Focus {
            focused: ui.rename_focused,
            set: |h: &mut H, f: bool| h.settings_ui_mut().remote.peers.rename_focused = f,
        },
        p,
        t,
    ));
    if let Some(message) = error {
        body = body.child(field_error(PEER_RENAME_INPUT_KEY, message, p, t));
    }
    let blocked = invalid.or_else(|| (draft.trim() == target.name).then_some("Change the name to save."));
    let footer = dialog_footer_explained(
        DialogActions {
            key: "peer-rename-actions",
            cancel_label: Some("Cancel"),
            confirm_label: Some("Save"),
            confirm_hidden: false,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _| close_rename(h)),
            on_confirm: Box::new(|h: &mut H, _| save_rename(h)),
        },
        blocked,
        &ui.rename_dialog,
        p,
        t,
    );
    let submit = SubmitOnEnter::new(|h: &mut H, _: &mut Tx| save_rename(h));
    dialog_submitting(
        blocked.is_none().then_some(submit),
        None,
        DialogFrame {
            key: "peer-rename-dialog",
            title: "Rename locally",
            description: Some("Only this device uses this name. The other computer keeps its own."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width().max(600.0), host.settings_viewport_height()),
        },
        &ui.rename_dialog,
        body,
        Some(footer),
        |h: &mut H, _| close_rename(h),
        &look.m,
        p,
        t,
    )
}

fn close_forget(host: &mut dyn SettingsHost) {
    let ui = &mut host.settings_ui_mut().remote.peers;
    ui.forgetting = None;
    ui.forget_dialog.open = false;
}

/// Forget stays open (`keepOpenOnConfirm`) until the computer is gone.
fn forget_dialog<H: SettingsHost + 'static>(host: &H, target: &PeerHostView, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().remote.peers;
    let host_label = local_computer_noun(host.platform());
    let id = target.id.clone();
    let footer = dialog_footer(
        DialogActions {
            key: "peer-forget-actions",
            cancel_label: Some("Cancel"),
            confirm_label: Some("Forget"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|h: &mut H, _| close_forget(h)),
            on_confirm: Box::new(move |h: &mut H, _| {
                let done = h.peer_host_remove(&id);
                if settle(h, done, "Couldn't forget that computer.") {
                    close_forget(h);
                }
            }),
        },
        &ui.forget_dialog,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: "peer-forget-dialog",
            title: &format!("Forget {}?", target.name),
            description: Some(&format!(
                "This {host_label} deletes its saved access and stops showing that computer's chats. To use it again, pair again. The other computer lists this {host_label} until you remove it there."
            )),
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width().max(600.0), host.settings_viewport_height()),
        },
        &ui.forget_dialog,
        None,
        footer,
        |h: &mut H, _| close_forget(h),
        &look.m,
        p,
        t,
    )
}

fn close_remove_route(host: &mut dyn SettingsHost) {
    let ui = &mut host.settings_ui_mut().remote.peers;
    ui.removing_route = None;
    ui.remove_route_dialog.open = false;
}

/// Remove route stays open (`keepOpenOnConfirm`) until the route is gone.
fn remove_route_dialog<H: SettingsHost + 'static>(host: &H, target: &PeerHostView, route_id: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().remote.peers;
    let (id, route_id) = (target.id.clone(), route_id.to_owned());
    let footer = dialog_footer(
        DialogActions {
            key: "peer-remove-route-actions",
            cancel_label: Some("Cancel"),
            confirm_label: Some("Remove route"),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _| close_remove_route(h)),
            on_confirm: Box::new(move |h: &mut H, _| {
                let done = h.peer_host_remove_route(&id, &route_id);
                if settle(h, done, "Couldn't remove this route.") {
                    close_remove_route(h);
                }
            }),
        },
        &ui.remove_route_dialog,
        p,
        t,
    );
    alert_dialog(
        AlertFrame {
            key: "peer-remove-route-dialog",
            title: "Remove learned route?",
            description: Some(
                "Stops using this route until you choose Restore learned routes. Removing the active route may briefly interrupt it.",
            ),
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width().max(600.0), host.settings_viewport_height()),
        },
        &ui.remove_route_dialog,
        None,
        footer,
        |h: &mut H, _| close_remove_route(h),
        &look.m,
        p,
        t,
    )
}

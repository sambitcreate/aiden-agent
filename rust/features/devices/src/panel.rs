//! Environment → Devices tab (`renderer/components/devices-panel.tsx`).

use aiden_devices::shared::devices::{
    DEVICE_SETUP_NOTICE, DeviceHostInfo, DeviceHostKind, DeviceHostStatus, DeviceKind, DevicePlatform,
    DevicePlatformAvailability, DeviceServiceState, DeviceSession, DeviceSummary, LOCAL_DEVICE_HOST_ID,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, el, row, text};

use crate::host::{DevicesCommand, DevicesHost, ViewerStreamStatus};
use crate::mini_player::device_mini_player_source;

pub const DEVICES_PANEL_KEY: &str = "devices-panel";
pub const DEVICES_SCREEN_KEY: &str = "devices-viewer-screen";

/// Renders the Environment → Devices panel.
pub fn devices_panel<H: DevicesHost>(host: &H) -> El {
    let (p, t, reduced) = host.devices_kit();
    let ui = host.devices_ui();

    let Some(state) = host.device_state() else {
        if let Some(err) = &ui.load_error {
            return col()
                .key(DEVICES_PANEL_KEY)
                .w_full()
                .h_full()
                .px(16.0)
                .py(16.0)
                .gap(8.0)
                .child(text(err.clone()).font(t.regular).color(p.text))
                .child(
                    Button::<H>::new("devices-retry-load", "Try again")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(|h, tx| h.on_device_command(DevicesCommand::Refresh, tx))
                        .build(&p, &t),
                );
        }
        return col()
            .key(DEVICES_PANEL_KEY)
            .w_full()
            .h_full()
            .px(16.0)
            .py(16.0)
            .child(text("Checking simulator status…").font(t.regular).color(p.text2));
    };

    if state.host_status == DeviceHostStatus::NeedsConsent && !state.consent.streaming {
        return render_consent_view::<H>(&p, &t, reduced, ui.compact);
    }

    if let Some(session) = active_session(state, ui.active_chat_id.as_deref(), ui.selected_session.as_ref()) {
        let key_pair = (session.host_id.clone(), session.device_id.clone());
        let dev = state.devices.iter().find(|d| d.host_id == session.host_id && d.id == session.device_id);
        let dev_name = dev.map(|d| d.name.clone()).unwrap_or_else(|| session.device_id.clone());
        let platform = dev.map(|d| d.platform).unwrap_or(DevicePlatform::Ios);

        if ui.floating_session.as_ref() == Some(&key_pair) {
            let (hid, did) = key_pair;
            return col()
                .key("devices-floating-placeholder")
                .w_full()
                .h_full()
                .px(16.0)
                .py(16.0)
                .gap(8.0)
                .child(text(format!("{dev_name} — Floating over chat")).font(t.strong).color(p.text))
                .child(
                    Button::<H>::new("devices-dock-btn", "Dock")
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .reduced(reduced)
                        .on_press(move |h, tx| {
                            h.on_device_command(
                                DevicesCommand::DockSession { host_id: hid.clone(), device_id: did.clone() },
                                tx,
                            );
                        })
                        .build(&p, &t),
                );
        }
        return render_viewer::<H>(host, session, &dev_name, platform, &p, &t, reduced);
    }

    let has_remote_host = state.hosts.iter().any(|h| {
        h.kind != DeviceHostKind::Local && (h.status == DeviceHostStatus::Ready || h.kind == DeviceHostKind::Ssh)
    });

    if !has_remote_host {
        match state.host_status {
            DeviceHostStatus::Disabled => {
                return col().key(DEVICES_PANEL_KEY).px(16.0).py(16.0).child(
                    text(state.unavailable_reason.clone().unwrap_or_else(|| "Simulators are disabled.".to_owned()))
                        .font(t.regular)
                        .color(p.text2),
                );
            }
            DeviceHostStatus::Installing => {
                return col()
                    .key(DEVICES_PANEL_KEY)
                    .px(16.0)
                    .py(16.0)
                    .child(text("Installing simulator helpers…").font(t.regular).color(p.text2));
            }
            DeviceHostStatus::Starting => {
                return col()
                    .key(DEVICES_PANEL_KEY)
                    .px(16.0)
                    .py(16.0)
                    .child(text("Starting simulator helper…").font(t.regular).color(p.text2));
            }
            DeviceHostStatus::Stopped => {
                return col()
                    .key(DEVICES_PANEL_KEY)
                    .px(16.0)
                    .py(16.0)
                    .gap(8.0)
                    .child(text("Simulator helper is stopped.").font(t.regular).color(p.text2))
                    .child(
                        Button::<H>::new("devices-start-helper", "Start")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .reduced(reduced)
                            .on_press(|h, tx| h.on_device_command(DevicesCommand::SetEnabled { enabled: true }, tx))
                            .build(&p, &t),
                    );
            }
            DeviceHostStatus::Unavailable => {
                return col().key(DEVICES_PANEL_KEY).px(16.0).py(16.0).child(
                    text(state.unavailable_reason.clone().unwrap_or_else(|| "Simulators are unavailable.".to_owned()))
                        .font(t.regular)
                        .color(p.text2),
                );
            }
            DeviceHostStatus::Error => {
                let err_msg = state
                    .host_statuses
                    .get(LOCAL_DEVICE_HOST_ID)
                    .and_then(|s| s.detail.clone())
                    .or_else(|| state.unavailable_reason.clone())
                    .unwrap_or_else(|| "Simulator helper error.".to_owned());
                return col()
                    .key(DEVICES_PANEL_KEY)
                    .px(16.0)
                    .py(16.0)
                    .gap(8.0)
                    .child(text(err_msg).font(t.regular).color(p.text))
                    .child(
                        Button::<H>::new("devices-retry-err", "Try again")
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .reduced(reduced)
                            .on_press(|h, tx| h.on_device_command(DevicesCommand::Refresh, tx))
                            .build(&p, &t),
                    );
            }
            DeviceHostStatus::Ready | DeviceHostStatus::NeedsConsent => {}
        }
    }

    render_picker::<H>(host, state, &p, &t, reduced)
}

fn active_session<'a>(
    state: &'a DeviceServiceState,
    active_chat_id: Option<&str>,
    selected_session: Option<&(String, String)>,
) -> Option<&'a DeviceSession> {
    // Sessions belong to a chat: a device picked in another chat is never this chat's viewer.
    let chat_id = active_chat_id?;
    let mut sessions = state.sessions.iter().filter(|s| s.chat_id == chat_id);
    if let Some((hid, did)) = selected_session
        && let Some(selected) = sessions.clone().find(|s| &s.host_id == hid && &s.device_id == did)
    {
        return Some(selected);
    }
    sessions.next()
}

fn render_consent_view<H: DevicesHost>(p: &Pal, t: &Type, reduced: bool, _compact: bool) -> El {
    col()
        .key("devices-consent")
        .w_full()
        .h_full()
        .px(16.0)
        .py(16.0)
        .gap(10.0)
        .child(text("Simulators").font(t.heading2).color(p.text))
        .child(text(DEVICE_SETUP_NOTICE).font(t.small).color(p.text2))
        .child(
            Button::<H>::new("devices-enable-consent", "Set up simulator streaming")
                .variant(Variant::Accent)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(|h, tx| h.on_device_command(DevicesCommand::SetEnabled { enabled: true }, tx))
                .build(p, t),
        )
}

fn render_picker<H: DevicesHost>(host: &H, state: &DeviceServiceState, p: &Pal, t: &Type, reduced: bool) -> El {
    let ui = host.devices_ui();
    let has_chat = ui.active_chat_id.is_some();
    let mut root = col().key(DEVICES_PANEL_KEY).w_full().h_full().px(12.0).py(12.0).gap(12.0);

    if !has_chat {
        root = root.child(text("Open a chat to launch a simulator.").font(t.small).color(p.text2));
    }

    let multiple_hosts = state.hosts.len() > 1 || state.hosts.iter().any(|h| h.kind != DeviceHostKind::Local);

    if multiple_hosts {
        for h_entry in &state.hosts {
            root = root.child(render_host_section::<H>(h_entry, state, has_chat, p, t, reduced));
        }
    } else {
        let local_platforms =
            state.hosts.iter().find(|h| h.kind == DeviceHostKind::Local).and_then(|h| h.platforms.as_deref());
        root = root.child(render_platform_sections::<H>(
            &state.devices,
            local_platforms,
            has_chat,
            p,
            t,
            reduced,
            LOCAL_DEVICE_HOST_ID,
        ));
    }

    let mut switches = col().gap(6.0);
    let agent_on = state.consent.agent_access;
    switches = switches.child(
        row()
            .gap(8.0)
            .child(
                Button::<H>::new("devices-agent-access", "Allow agent access")
                    .variant(if agent_on { Variant::Accent } else { Variant::Muted })
                    .size(Size::Small)
                    .reduced(reduced)
                    .on_press(move |h, tx| {
                        h.on_device_command(DevicesCommand::SetAgentAccess { enabled: !agent_on }, tx);
                    })
                    .build(p, t),
            )
            .child(text("Installs agent-device via npm for agent control.").font(t.small).color(p.text2)),
    );
    if state.host_status == DeviceHostStatus::Ready {
        let share_on = state.consent.peer_sharing;
        switches = switches.child(
            Button::<H>::new("devices-share-paired", "Share with paired Macs")
                .variant(if share_on { Variant::Accent } else { Variant::Muted })
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |h, tx| {
                    h.on_device_command(DevicesCommand::SetShareWithPairedHosts { enabled: !share_on }, tx);
                })
                .build(p, t),
        );
    }
    root.child(switches)
}

fn render_host_section<H: DevicesHost>(
    entry: &DeviceHostInfo,
    state: &DeviceServiceState,
    has_chat: bool,
    p: &Pal,
    t: &Type,
    reduced: bool,
) -> El {
    let mut section = col().key(format!("host-{}", entry.id)).gap(6.0);
    section = section.child(text(entry.name.clone()).font(t.strong).color(p.text));
    if entry.kind == DeviceHostKind::Ssh && entry.status != DeviceHostStatus::Ready {
        let host_id = entry.id.clone();
        section = section.child(
            Button::<H>::new(format!("ssh-connect-{host_id}"), "Connect")
                .variant(Variant::Filled)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |h, tx| {
                    h.on_device_command(DevicesCommand::ConnectSshHost { host_id: host_id.clone() }, tx);
                })
                .build(p, t),
        );
        return section;
    }

    let host_devices: Vec<DeviceSummary> = state.devices.iter().filter(|d| d.host_id == entry.id).cloned().collect();

    section.child(render_platform_sections::<H>(
        &host_devices,
        entry.platforms.as_deref(),
        has_chat,
        p,
        t,
        reduced,
        &entry.id,
    ))
}

fn render_platform_sections<H: DevicesHost>(
    devices: &[DeviceSummary],
    platforms: Option<&[DevicePlatformAvailability]>,
    has_chat: bool,
    p: &Pal,
    t: &Type,
    reduced: bool,
    prefix: &str,
) -> El {
    let ios: Vec<&DeviceSummary> = devices.iter().filter(|d| d.platform == DevicePlatform::Ios).collect();
    let android: Vec<&DeviceSummary> = devices.iter().filter(|d| d.platform == DevicePlatform::Android).collect();

    let mut box_el = col().gap(8.0);

    let mut ios_col = col().gap(4.0).child(text("iOS Simulators").font(t.strong).color(p.text));
    if ios.is_empty() {
        if let Some(reason) = platforms
            .and_then(|pl| pl.iter().find(|a| a.platform == DevicePlatform::Ios && !a.available))
            .and_then(|a| a.reason.clone())
        {
            ios_col = ios_col.child(text(reason).font(t.small).color(p.text2));
        }
    } else {
        for d in ios {
            ios_col = ios_col.child(render_device_row::<H>(d, has_chat, p, t, reduced, prefix));
        }
    }
    box_el = box_el.child(ios_col);

    let android_unavail = platforms
        .and_then(|pl| pl.iter().find(|a| a.platform == DevicePlatform::Android && !a.available))
        .and_then(|a| a.reason.clone());
    if !android.is_empty() || android_unavail.is_some() {
        let mut and_col = col().gap(4.0).child(text("Android Emulators").font(t.strong).color(p.text));
        if android.is_empty() {
            if let Some(reason) = android_unavail {
                and_col = and_col.child(text(reason).font(t.small).color(p.text2));
            }
        } else {
            for d in android {
                and_col = and_col.child(render_device_row::<H>(d, has_chat, p, t, reduced, prefix));
            }
        }
        box_el = box_el.child(and_col);
    }

    box_el
}

fn render_device_row<H: DevicesHost>(
    d: &DeviceSummary,
    has_chat: bool,
    p: &Pal,
    t: &Type,
    reduced: bool,
    prefix: &str,
) -> El {
    let action_label = if d.booted { "Open" } else { "Boot & open" };
    let device_id = d.id.clone();
    let host_id = d.host_id.clone();
    row()
        .key(format!("device-row-{prefix}-{}", d.id))
        .gap(8.0)
        .child(text(d.name.clone()).font(t.regular).color(p.text))
        .child(text(d.version.clone()).font(t.small).color(p.text2))
        .child(
            Button::<H>::new(format!("open-{prefix}-{}", d.id), format!("{action_label} {}", d.name))
                .variant(Variant::Filled)
                .size(Size::Small)
                .reduced(reduced)
                .disabled(!has_chat)
                .on_press(move |h, tx| {
                    h.on_device_command(
                        DevicesCommand::OpenDevice { host_id: host_id.clone(), device_id: device_id.clone() },
                        tx,
                    );
                })
                .build(p, t),
        )
}

fn ax_node_at(nodes: &[aiden_devices::client::ax::AxNode], x: f64, y: f64) -> Option<(String, String)> {
    nodes
        .iter()
        .filter(|node| {
            node.frame.width > 0.0
                && node.frame.height > 0.0
                && x >= node.frame.x
                && x <= node.frame.x + node.frame.width
                && y >= node.frame.y
                && y <= node.frame.y + node.frame.height
        })
        .min_by(|a, b| {
            let area = |n: &aiden_devices::client::ax::AxNode| n.frame.width * n.frame.height;
            area(a).total_cmp(&area(b))
        })
        .map(|node| (node.label.clone(), node.role.clone()))
}

fn pointer_phase(phase: rune::Phase) -> &'static str {
    match phase {
        rune::Phase::Down => "begin",
        rune::Phase::Move => "move",
        rune::Phase::Up => "end",
    }
}

fn render_viewer<H: DevicesHost>(
    host: &H,
    session: &DeviceSession,
    device_name: &str,
    platform: DevicePlatform,
    p: &Pal,
    t: &Type,
    reduced: bool,
) -> El {
    let ui = host.devices_ui();
    let hid = session.host_id.clone();
    let did = session.device_id.clone();
    let is_android = platform == DevicePlatform::Android;
    let is_local = session.host_id == LOCAL_DEVICE_HOST_ID;

    let mut rail = row().key("devices-viewer-rail").flex_wrap().gap(6.0);
    if is_android {
        rail = rail
            .child(rail_btn::<H>(&hid, &did, "back", "Back", p, t, reduced))
            .child(rail_btn::<H>(&hid, &did, "home", "Home", p, t, reduced))
            .child(rail_btn::<H>(&hid, &did, "recents", "Recents", p, t, reduced))
            .child(rail_btn::<H>(&hid, &did, "power", "Power", p, t, reduced));
    } else {
        rail = rail
            .child(rail_btn::<H>(&hid, &did, "home", "Home", p, t, reduced))
            .child(rail_btn::<H>(&hid, &did, "rotate", "Rotate", p, t, reduced));
    }

    let (h_ss, d_ss) = (hid.clone(), did.clone());
    rail = rail.child(
        Button::<H>::new("viewer-screenshot", "Screenshot to chat")
            .variant(Variant::Muted)
            .size(Size::Small)
            .reduced(reduced)
            .on_press(move |h, tx| {
                h.on_device_command(
                    DevicesCommand::AttachScreenshot { host_id: h_ss.clone(), device_id: d_ss.clone() },
                    tx,
                );
            })
            .build(p, t),
    );

    if is_local {
        let (h_rec, d_rec) = (hid.clone(), did.clone());
        let rec_label = if ui.recording { "Stop recording" } else { "Record" };
        rail = rail.child(
            Button::<H>::new("viewer-record", rec_label)
                .variant(Variant::Muted)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |h, tx| {
                    h.on_device_command(
                        DevicesCommand::ToggleRecording { host_id: h_rec.clone(), device_id: d_rec.clone() },
                        tx,
                    );
                })
                .build(p, t),
        );
    }

    if ui.can_float {
        let (h_fl, d_fl) = (hid.clone(), did.clone());
        rail = rail.child(
            Button::<H>::new("viewer-float", "Float over chat")
                .variant(Variant::Muted)
                .size(Size::Small)
                .reduced(reduced)
                .on_press(move |h, tx| {
                    h.on_device_command(
                        DevicesCommand::FloatSession { host_id: h_fl.clone(), device_id: d_fl.clone() },
                        tx,
                    );
                })
                .build(p, t),
        );
    }

    let (h_tools, d_tools) = (hid.clone(), did.clone());
    rail = rail.child(
        Button::<H>::new("viewer-tools-toggle", "Device tools")
            .variant(if ui.tools_drawer_open { Variant::Accent } else { Variant::Muted })
            .size(Size::Small)
            .reduced(reduced)
            .on_press(move |h, tx| {
                let next = !h.devices_ui().tools_drawer_open;
                h.devices_ui_mut().tools_drawer_open = next;
                let _ = (&h_tools, &d_tools);
                if next {
                    tx.focus("close-device-tools", true);
                }
            })
            .build(p, t),
    );
    let (h_sh, d_sh) = (hid.clone(), did.clone());
    rail = rail.child(
        Button::<H>::new("viewer-shutdown", "Shut down simulator")
            .variant(Variant::Muted)
            .size(Size::Small)
            .reduced(reduced)
            .on_press(move |h, _tx| {
                h.devices_ui_mut().shutdown_confirm = Some((h_sh.clone(), d_sh.clone()));
            })
            .build(p, t),
    );
    let (h_cl, d_cl) = (hid.clone(), did.clone());
    let (h_drag, d_drag) = (hid.clone(), did.clone());
    let (h_key, d_key) = (hid.clone(), did.clone());
    rail = rail.child(
        Button::<H>::new("viewer-close", "Close simulator")
            .variant(Variant::Muted)
            .size(Size::Small)
            .reduced(reduced)
            .on_press(move |h, tx| {
                h.on_device_command(
                    DevicesCommand::CloseSession { host_id: h_cl.clone(), device_id: d_cl.clone() },
                    tx,
                );
            })
            .build(p, t),
    );

    let screen_mode = match (ui.stream_status, ui.frame_3d_ready) {
        (ViewerStreamStatus::Offline, _) => "Disconnected",
        (_, true) => "3D device frame",
        (_, false) => "Flat screen",
    };

    // The live screen: the newest decoded frame (when one arrived), the touch layer and the
    // accessibility overlay. Pointer events travel as normalized touches, so the element that takes
    // them is exactly the picture: fitted into the stage around it, never stretched or padded.
    let kind = host
        .device_state()
        .and_then(|state| state.devices.iter().find(|d| d.host_id == hid && d.id == did))
        .map_or(DeviceKind::Other, |d| d.kind);
    let source = ui
        .frame_size
        .map_or_else(|| device_mini_player_source(kind), |(width, height)| (f64::from(width), f64::from(height)));
    let stage = ui.stage_rect.map_or((0.0, 0.0), |rect| (rect[2], rect[3]));
    let (screen_w, screen_h) = fitted_screen(source, (stage.0 - 2.0 * STAGE_PADDING, stage.1 - 2.0 * STAGE_PADDING));
    let mut screen = col()
        .key(DEVICES_SCREEN_KEY)
        .role("application")
        .label(format!("{device_name} screen. Click or drag to touch; type to send keys while focused."))
        .focusable(true)
        .w(screen_w)
        .h(screen_h)
        .radius(aiden_theme::generated::RADII.control)
        .on_layout(|h: &mut H, rect: [f32; 4]| {
            h.devices_ui_mut().screen_rect = Some(rect);
        })
        .on_pointer_move_local(|h: &mut H, ev, _tx| {
            if !h.devices_ui().ax_overlay_enabled || ev.w <= 0.0 || ev.h <= 0.0 {
                return;
            }
            let x = f64::from(ev.x / ev.w);
            let y = f64::from(ev.y / ev.h);
            let hover = ax_node_at(h.device_ax_nodes(), x, y);
            if h.devices_ui().ax_hover != hover {
                h.devices_ui_mut().ax_hover = hover;
            }
        })
        .on_drag(move |h: &mut H, d: &mut rune::Drag, tx: &mut Tx| {
            let phase = pointer_phase(d.phase);
            let w = d.w.max(1.0);
            let hgt = d.h.max(1.0);
            let x = f64::from(d.x / w).clamp(0.0, 1.0);
            let y = f64::from(d.y / hgt).clamp(0.0, 1.0);
            let mods = tx.mods();
            let alt = mods.alt && !mods.cmd && !mods.ctrl;
            let second = alt.then(|| ((1.0 - x).clamp(0.0, 1.0), (1.0 - y).clamp(0.0, 1.0)));
            if d.phase != rune::Phase::Move || h.devices_ui().ax_overlay_enabled {
                let hover = ax_node_at(h.device_ax_nodes(), x, y);
                if h.devices_ui().ax_hover != hover {
                    h.devices_ui_mut().ax_hover = hover;
                }
            }
            {
                let ui = h.devices_ui_mut();
                match (phase, second) {
                    ("end", _) => ui.touch_dots.clear(),
                    (_, Some(mirror)) => ui.touch_dots = vec![(x, y), mirror],
                    _ => ui.touch_dots.clear(),
                }
            }
            h.on_device_command(
                DevicesCommand::ViewerPointer {
                    host_id: h_drag.clone(),
                    device_id: d_drag.clone(),
                    phase: phase.to_string(),
                    x,
                    y,
                    second,
                },
                tx,
            );
        })
        .on_key(move |h: &mut H, ev, tx| {
            // Tab and Command shortcuts stay with the app, so keyboard users can always leave.
            let Some(code) = device_key_code(&ev.key) else { return false };
            let (host_id, device_id, phase) = (h_key.clone(), d_key.clone(), "down".to_string());
            h.on_device_command(DevicesCommand::ViewerKey { host_id, device_id, code, phase }, tx);
            true
        });

    if let Some(frame) = &ui.frame {
        screen = screen.child(
            el().key("devices-viewer-frame")
                .role("img")
                .label(format!("{device_name} screen"))
                .w_full()
                .h_full()
                .pixels(frame.pixels()),
        );
    }

    if ui.ax_overlay_enabled
        && let Some(rect) = ui.screen_rect
    {
        let rw = rect[2];
        let rh = rect[3];
        for node in host.device_ax_nodes() {
            // The overlay is laid out inside the screen box, in its local coordinates.
            let x = (node.frame.x as f32) * rw;
            let y = (node.frame.y as f32) * rh;
            let w = (node.frame.width as f32) * rw;
            let h_px = (node.frame.height as f32) * rh;
            screen = screen.child(
                el().key(format!("device-ax-frame-{}", node.id))
                    .absolute(x, y)
                    .w(w.max(1.0))
                    .h(h_px.max(1.0))
                    .radius(2.0)
                    .border(1.0, p.accent),
            );
        }
        if let Some((label, role)) = &ui.ax_hover {
            let display = crate::features::ax_hovered_display(Some(label), Some(role));
            screen = screen.child(text(display).key("device-ax-label").font(t.small).color(p.text).absolute(6.0, 6.0));
        }
    }
    if !ui.touch_dots.is_empty()
        && let Some(rect) = ui.screen_rect
    {
        for (index, (x, y)) in ui.touch_dots.iter().enumerate() {
            screen = screen.child(
                el().key(format!("device-touch-dot-{index}"))
                    .absolute((*x as f32) * rect[2] - 8.0, (*y as f32) * rect[3] - 8.0)
                    .size(16.0, 16.0)
                    .radius(8.0)
                    .fill(p.accent),
            );
        }
    }

    col()
        .key(DEVICES_PANEL_KEY)
        .w_full()
        .h_full()
        .px(12.0)
        .py(12.0)
        .gap(8.0)
        .child(
            row().gap(8.0).child(text(device_name.to_owned()).font(t.strong).color(p.text)).child(
                text(ui.stream_status.label())
                    .key("device-viewer-status")
                    .role("status")
                    .label(ui.stream_status.label())
                    .font(t.small)
                    .color(p.text2),
            ),
        )
        .child(rail)
        .child(
            col()
                .key("devices-viewer-stage")
                .w_full()
                .grow(1.0)
                .min_h(200.0)
                .min_w(0.0)
                .radius(aiden_theme::generated::RADII.control)
                .fill(p.well)
                .items_center()
                .justify_center()
                .on_layout(|h: &mut H, rect: [f32; 4]| h.devices_ui_mut().stage_rect = Some(rect))
                .child(screen),
        )
        .child(text(screen_mode).font(t.small).color(p.text2))
}

/// The gap kept around the screen inside its stage.
const STAGE_PADDING: f32 = 8.0;

/// `fittedScreenStyle`: the largest `source`-shaped box inside `space`.
pub(crate) fn fitted_screen(source: (f64, f64), space: (f32, f32)) -> (f32, f32) {
    let (width, height) = (source.0.max(1.0) as f32, source.1.max(1.0) as f32);
    let scale = (space.0.max(1.0) / width).min(space.1.max(1.0) / height);
    (width * scale, height * scale)
}

/// The `KeyboardEvent.code` a focused screen sends for `key` (`text:<typed>` for characters);
/// `None` for keys that stay with the app.
pub(crate) fn device_key_code(key: &rune::Key) -> Option<String> {
    let code = match key {
        rune::Key::Text(typed) => return Some(format!("text:{typed}")),
        rune::Key::Enter => "Enter",
        rune::Key::Escape => "Escape",
        rune::Key::Backspace => "Backspace",
        rune::Key::Delete => "Delete",
        rune::Key::Left => "ArrowLeft",
        rune::Key::Right => "ArrowRight",
        rune::Key::Up => "ArrowUp",
        rune::Key::Down => "ArrowDown",
        _ => return None,
    };
    Some(code.to_owned())
}

fn rail_btn<H: DevicesHost>(hid: &str, did: &str, action: &str, label: &str, p: &Pal, t: &Type, reduced: bool) -> El {
    let h_c = hid.to_owned();
    let d_c = did.to_owned();
    let act_c = action.to_owned();
    Button::<H>::new(format!("viewer-rail-{action}"), label)
        .variant(Variant::Muted)
        .size(Size::Small)
        .reduced(reduced)
        .on_press(move |h, tx| {
            h.on_device_command(
                DevicesCommand::ViewerAction { host_id: h_c.clone(), device_id: d_c.clone(), action: act_c.clone() },
                tx,
            );
        })
        .build(p, t)
}

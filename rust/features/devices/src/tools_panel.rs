//! Device tools drawer (`renderer/components/device-tools-panel.tsx`,
//! `device-duo-controls.tsx`, `device-android-fold-controls.tsx`).

use std::rc::Rc;

use aiden_devices::client::{DuoCommand, DuoFold, DuoPose, FoldPosture, duo_fold_state, duo_hold_orientation};
use aiden_devices::shared::devices::{
    DeviceActionKind, DeviceAppearance, DeviceColorFilter, DeviceLiquidGlass, DeviceOrientationValue, DevicePermission,
    DevicePermissionDecision, DevicePlatform, DeviceSettings, DeviceTextSize, DeviceToggle,
};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::SelectHandler;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::input_submitting;
use aiden_ui::pal::Tone;
use rune::{El, Icon, TextEdit, Tx, col, icon, row, text};

use crate::panel::rule;

use crate::controls::{DrawerSelect, drawer_select, tx_segmented, tx_switch};
use crate::features::{
    DeviceTools, alert_note, device_feature_sections, field_focus, note, set_field_focus, status_note, tools_row,
    tools_section,
};
use crate::host::{
    DevicesCommand, DevicesHost, ToolsField, ToolsSelect, push_text, start_device_action, start_shown_device_action,
};
use crate::host_diagnostics::device_host_diagnostics;

type Options = &'static [(&'static str, &'static str)];

/// `DEVICE_TEXT_SIZE_OPTIONS`.
pub const DEVICE_TEXT_SIZE_OPTIONS: Options =
    &[("small", "Small"), ("default", "Default"), ("large", "Large"), ("extra-large", "Extra large")];

const COLOR_FILTERS: Options = &[
    ("none", "None"),
    ("grayscale", "Grayscale"),
    ("red-green", "Red / green (protanopia)"),
    ("green-red", "Green / red (deuteranopia)"),
    ("blue-yellow", "Blue / yellow (tritanopia)"),
];

const TOGGLES: [(DeviceToggle, &str, &str); 6] = [
    (DeviceToggle::ReduceMotion, "reduce-motion", "Reduce Motion"),
    (DeviceToggle::IncreaseContrast, "increase-contrast", "Increase Contrast"),
    (DeviceToggle::ReduceTransparency, "reduce-transparency", "Reduce Transparency"),
    (DeviceToggle::ShowBorders, "show-borders", "Show Borders"),
    (DeviceToggle::VoiceOver, "voice-over", "VoiceOver"),
    (DeviceToggle::NetworkEnabled, "network", "Network (Wi-Fi and data)"),
];

/// `DEVICE_ORIENTATION_OPTIONS`.
pub const DEVICE_ORIENTATION_OPTIONS: Options = &[("portrait", "Portrait"), ("landscape_left", "Landscape")];

const PERMISSIONS: Options = &[
    ("camera", "Camera"),
    ("microphone", "Microphone"),
    ("photos", "Photos"),
    ("contacts", "Contacts"),
    ("calendar", "Calendar"),
    ("reminders", "Reminders"),
    ("location", "Location"),
    ("notifications", "Notifications"),
    ("motion", "Motion"),
    ("media-library", "Media library"),
    ("faceid", "Face ID"),
];

/// `DEVICE_LOCATION_PRESETS`.
pub const DEVICE_LOCATION_PRESETS: [(&str, f64, f64); 5] = [
    ("San Francisco", 37.7749, -122.4194),
    ("New York", 40.7128, -74.006),
    ("London", 51.5074, -0.1278),
    ("Stockholm", 59.3293, 18.0686),
    ("Tokyo", 35.6762, 139.6503),
];

/// The option that spells `value`, for enums whose names only their parser knows.
fn option_of<V: PartialEq>(options: Options, value: Option<V>, parse: fn(&str) -> Option<V>) -> Option<&'static str> {
    let value = value?;
    options.iter().map(|(id, _)| *id).find(|id| parse(id).as_ref() == Some(&value))
}

fn toggle_value(settings: &DeviceSettings, toggle: DeviceToggle) -> Option<bool> {
    match toggle {
        DeviceToggle::ReduceMotion => settings.reduce_motion,
        DeviceToggle::IncreaseContrast => settings.increase_contrast,
        DeviceToggle::ReduceTransparency => settings.reduce_transparency,
        DeviceToggle::ShowBorders => settings.show_borders,
        DeviceToggle::VoiceOver => settings.voice_over,
        DeviceToggle::NetworkEnabled => settings.network_enabled,
    }
}

/// `parseCoordinates`: both filled in, finite and on Earth.
pub fn parse_coordinates(latitude: &str, longitude: &str) -> Option<(f64, f64)> {
    let latitude: f64 = latitude.trim().parse().ok()?;
    let longitude: f64 = longitude.trim().parse().ok()?;
    // Out of range also covers the infinities and NaN that Rust parses by name.
    ((-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude)).then_some((latitude, longitude))
}

/// A choice that starts the action its value names.
fn choose<H: DevicesHost>(
    device: &(String, String),
    action: impl Fn(&str) -> Option<DeviceActionKind> + 'static,
) -> SelectHandler<H> {
    let device = device.clone();
    Rc::new(move |h: &mut H, value: &str, tx: &mut Tx| {
        if let Some(action) = action(value) {
            start_device_action(h, &device, action, None, tx);
        }
    })
}

/// One drawer text field bound to its `DeviceToolsUi` edit.
macro_rules! tools_input {
    ($host:expr, $key:expr, $label:expr, $field:ident, $edit:ident, $placeholder:expr, $disabled:expr, $submit:expr) => {{
        let (p, t, _) = $host.devices_kit();
        input_submitting::<H>(
            $key,
            $label,
            &$host.devices_ui().tools.$edit,
            |h| &mut h.devices_ui_mut().tools.$edit,
            $placeholder,
            (false, $disabled),
            field_focus($host, ToolsField::$field, |h, on| set_field_focus(h, ToolsField::$field, on)),
            $submit,
            &p,
            &t,
        )
    }};
}

fn actions_row() -> El {
    row().w_full().gap(6.0).items_center()
}

fn tool_button<H: DevicesHost>(
    tools: &DeviceTools<'_>,
    key: &str,
    label: &str,
    disabled: bool,
    press: impl Fn(&mut H, &mut Tx) + 'static,
) -> El {
    tools.button::<H>(key, label).disabled(disabled).on_press(press).build(tools.p, tools.t)
}

fn typed(edit: &TextEdit) -> Option<String> {
    let value = edit.text.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

fn open_typed_url<H: DevicesHost>(h: &mut H, tx: &mut Tx) {
    if let Some(url) = typed(&h.devices_ui().tools.url) {
        start_shown_device_action(h, DeviceActionKind::OpenUrl { url }, Some(ToolsField::Url), tx);
    }
}

fn launch_typed_app<H: DevicesHost>(h: &mut H, tx: &mut Tx) {
    if let Some(app_id) = typed(&h.devices_ui().tools.launch_app) {
        start_shown_device_action(h, DeviceActionKind::LaunchApp { app_id }, Some(ToolsField::LaunchApp), tx);
    }
}

fn send_typed_push<H: DevicesHost>(h: &mut H, tx: &mut Tx) {
    let ui = h.devices_ui();
    if let (Some(payload), Some(app_id)) = (typed(&ui.tools.push_text), ui.frontmost_app()) {
        start_shown_device_action(h, push_text(app_id, payload), Some(ToolsField::PushText), tx);
    }
}

fn set_typed_location<H: DevicesHost>(h: &mut H, tx: &mut Tx) {
    let tools = &h.devices_ui().tools;
    if let Some((latitude, longitude)) = parse_coordinates(&tools.latitude.text, &tools.longitude.text) {
        start_shown_device_action(h, DeviceActionKind::SetLocation { latitude, longitude }, None, tx);
    }
}

/// The drawer beside the viewer (`DeviceToolsPanel`), with the power-feature sections and host
/// diagnostics below the typed actions.
pub(crate) fn device_tools_drawer<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let state = ui.controls.state();
    let disabled = ui.controls.disabled();
    let android = tools.platform == DevicePlatform::Android;
    let close = tools.icon_button::<H>("close-device-tools", "Close device tools", &lucide::X).on_press(|h, tx| {
        h.devices_ui_mut().tools_drawer_open = false;
        tx.focus("viewer-tools-toggle", tx.by_keys());
    });
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .pl(12.0)
        .pr(8.0)
        .py(6.0)
        .child(text("Device tools").role("heading").level(2).label("Device tools").font(t.small_strong).color(p.text))
        .child(close.build(p, t));
    let mut body = col()
        .key("device-tools-body")
        .w_full()
        .min_h(0.0)
        .shrink()
        .px(12.0)
        .pt(4.0)
        .pb(12.0)
        .scroll(rune::ScrollSpec::default());
    if let Some(error) = &state.error {
        body = body.child(
            row()
                .w_full()
                .mt(8.0)
                .px(9.0)
                .py(6.0)
                .radius(RADII.menu)
                .fill(p.status(Tone::Red).surface)
                .child(alert_note("device-tools-error", error.clone(), p, t).min_w(0.0)),
        );
    } else if state.settings.is_none() {
        body = body.child(col().w_full().mt(8.0).child(status_note(
            "device-tools-reading",
            if android { "Reading emulator settings…" } else { "Reading simulator settings…" },
            p,
            t,
        )));
    }
    let mut sections = vec![
        app_section(host, tools, disabled),
        settings_section(host, tools, disabled),
        location_section(host, tools, disabled),
        permissions_section(host, tools, disabled),
    ];
    if !android {
        sections.push(push_section(host, tools, disabled));
    }
    sections.extend(device_feature_sections(host, tools));
    sections.extend(device_host_diagnostics(host));
    for (i, section) in sections.into_iter().enumerate() {
        if i > 0 {
            body = body.child(rule(p));
        }
        body = body.child(section);
    }
    col()
        .key("device-tools-drawer")
        .role("region")
        .label("Device tools")
        .busy(state.pending)
        .w_full()
        .min_h(0.0)
        .shrink()
        .child(header)
        .child(rule(p))
        .child(body)
}

fn app_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, disabled: bool) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let id_label = app_id_label(tools.platform);
    let foreground = ui.frontmost_app().unwrap_or_else(|| "—".to_owned());
    let shown = text(foreground).key("device-tools-foreground").font(t.code).color(p.text).min_w(0.0).truncate();
    let mut section = tools_section("device-tools-app", "App", p, t).child(tools_row("Foreground", shown, p, t));
    if let Some(app) = ui.frontmost_app() {
        let (quit, relaunch) = (app.clone(), app);
        section = section.child(
            actions_row()
                .child(tool_button::<H>(tools, "tools-quit", "Quit", disabled, move |h, tx| {
                    start_shown_device_action(h, DeviceActionKind::TerminateApp { app_id: quit.clone() }, None, tx);
                }))
                .child(tool_button::<H>(tools, "tools-relaunch", "Relaunch", disabled, move |h, tx| {
                    start_shown_device_action(h, DeviceActionKind::LaunchApp { app_id: relaunch.clone() }, None, tx);
                })),
        );
    }
    let url = tools_input!(
        host,
        "tools-url",
        "URL to open",
        Url,
        url,
        "https://… or myapp://",
        disabled,
        Some(open_typed_url::<H>)
    );
    let launch_label = format!("{id_label} to launch");
    let launch = tools_input!(
        host,
        "tools-launch-app",
        &launch_label,
        LaunchApp,
        launch_app,
        &launch_label,
        disabled,
        Some(launch_typed_app::<H>)
    );
    let no_url = disabled || typed(&ui.tools.url).is_none();
    let no_app = disabled || typed(&ui.tools.launch_app).is_none();
    section
        .child(actions_row().child(url.grow(1.0).min_w(0.0)).child(tool_button::<H>(
            tools,
            "tools-open-url",
            "Open",
            no_url,
            open_typed_url::<H>,
        )))
        .child(actions_row().child(launch.grow(1.0).min_w(0.0)).child(tool_button::<H>(
            tools,
            "tools-launch",
            "Launch",
            no_app,
            launch_typed_app::<H>,
        )))
}

fn app_id_label(platform: DevicePlatform) -> &'static str {
    if platform == DevicePlatform::Android { "Package name" } else { "Bundle ID" }
}

fn settings_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, disabled: bool) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let settings = ui.controls.state().settings.clone().unwrap_or_default();
    let android = tools.platform == DevicePlatform::Android;
    let appearance: Options = &[("light", "Light"), ("dark", "Dark")];
    let appearance = tx_segmented::<H>(
        "tools-appearance",
        "Appearance",
        appearance,
        (option_of(appearance, settings.appearance, DeviceAppearance::parse), disabled),
        choose(tools.device, |value| Some(DeviceActionKind::SetAppearance { value: DeviceAppearance::parse(value)? })),
        (p, t),
    );
    let text_size = DrawerSelect {
        key: "tools-text-size",
        label: "Text size",
        which: ToolsSelect::TextSize,
        options: DEVICE_TEXT_SIZE_OPTIONS.to_vec(),
        value: option_of(DEVICE_TEXT_SIZE_OPTIONS, settings.text_size, DeviceTextSize::parse),
        placeholder: "Unknown",
        disabled,
    };
    let text_size = drawer_select(
        host,
        &text_size,
        choose(tools.device, |value| Some(DeviceActionKind::SetTextSize { value: DeviceTextSize::parse(value)? })),
    );
    let mut section = tools_section("device-tools-settings", if android { "Emulator" } else { "Simulator" }, p, t)
        .child(tools_row("Appearance", appearance, p, t))
        .child(tools_row("Text size", text_size, p, t));
    if android {
        let orientation = tx_segmented::<H>(
            "tools-orientation",
            "Orientation",
            DEVICE_ORIENTATION_OPTIONS,
            (None, disabled),
            choose(tools.device, |value| {
                Some(DeviceActionKind::SetOrientation { value: DeviceOrientationValue::parse(value)? })
            }),
            (p, t),
        );
        section = section.child(tools_row("Orientation", orientation, p, t));
    } else {
        let glass: Options = &[("clear", "Clear"), ("tinted", "Tinted")];
        let glass = tx_segmented::<H>(
            "tools-liquid-glass",
            "Liquid Glass",
            glass,
            (
                option_of(glass, settings.liquid_glass, DeviceLiquidGlass::parse),
                disabled || settings.liquid_glass.is_none(),
            ),
            choose(tools.device, |value| {
                Some(DeviceActionKind::SetLiquidGlass { value: DeviceLiquidGlass::parse(value)? })
            }),
            (p, t),
        );
        let filter = DrawerSelect {
            key: "tools-color-filter",
            label: "Color filter",
            which: ToolsSelect::ColorFilter,
            options: COLOR_FILTERS.to_vec(),
            value: option_of(COLOR_FILTERS, settings.color_filter, DeviceColorFilter::parse),
            placeholder: "Unknown",
            disabled: disabled || settings.color_filter.is_none(),
        };
        let filter = drawer_select(
            host,
            &filter,
            choose(tools.device, |value| {
                Some(DeviceActionKind::SetColorFilter { value: DeviceColorFilter::parse(value)? })
            }),
        );
        section = section.child(tools_row("Liquid Glass", glass, p, t)).child(tools_row("Color filter", filter, p, t));
    }
    for (setting, key, label) in TOGGLES {
        if !setting.supported_on(tools.platform) {
            continue;
        }
        let value = toggle_value(&settings, setting);
        let on = value.unwrap_or(false);
        let control = tx_switch::<H>(
            &format!("tools-toggle-{key}"),
            label,
            (on, disabled || value.is_none()),
            move |h, tx| start_shown_device_action(h, DeviceActionKind::SetToggle { setting, value: !on }, None, tx),
            p,
        );
        section = section.child(tools_row(label, control, p, t));
    }
    section
}

fn location_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, disabled: bool) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let latitude = tools_input!(host, "tools-latitude", "Latitude", Latitude, latitude, "Latitude", disabled, None);
    let longitude =
        tools_input!(host, "tools-longitude", "Longitude", Longitude, longitude, "Longitude", disabled, None);
    let preset = DrawerSelect {
        key: "tools-location-preset",
        label: "Location preset",
        which: ToolsSelect::LocationPreset,
        options: DEVICE_LOCATION_PRESETS.iter().map(|(name, _, _)| (*name, *name)).collect(),
        value: None,
        placeholder: "Preset…",
        disabled,
    };
    let preset = drawer_select::<H>(
        host,
        &preset,
        Rc::new(|h: &mut H, name: &str, tx: &mut Tx| {
            let Some((_, latitude, longitude)) = DEVICE_LOCATION_PRESETS.iter().find(|preset| preset.0 == name) else {
                return;
            };
            let fields = &mut h.devices_ui_mut().tools;
            fields.latitude = TextEdit::new(latitude.to_string());
            fields.longitude = TextEdit::new(longitude.to_string());
            set_typed_location(h, tx);
        }),
    );
    let unset = disabled || parse_coordinates(&ui.tools.latitude.text, &ui.tools.longitude.text).is_none();
    let mut actions = actions_row().child(preset).child(tool_button::<H>(
        tools,
        "tools-set-location",
        "Set",
        unset,
        set_typed_location::<H>,
    ));
    // The emulator keeps its last fix; there is nothing to clear.
    if tools.platform == DevicePlatform::Ios {
        let clear = tools.button::<H>("tools-clear-location", "Clear").variant(Variant::Transparent).disabled(disabled);
        actions = actions.child(
            clear
                .on_press(|h, tx| {
                    let fields = &mut h.devices_ui_mut().tools;
                    fields.latitude = TextEdit::default();
                    fields.longitude = TextEdit::default();
                    start_shown_device_action(h, DeviceActionKind::ClearLocation, None, tx);
                })
                .build(p, t),
        );
    }
    tools_section("device-tools-location", "Location", p, t)
        .child(actions_row().child(latitude.grow(1.0).min_w(0.0)).child(longitude.grow(1.0).min_w(0.0)))
        .child(actions)
}

fn permissions_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, disabled: bool) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let android = tools.platform == DevicePlatform::Android;
    let id_label = app_id_label(tools.platform);
    let label = format!("{id_label} for permissions");
    let placeholder = ui.frontmost_app().unwrap_or_else(|| id_label.to_owned());
    let app =
        tools_input!(host, "tools-permission-app", &label, PermissionApp, permission_app, &placeholder, disabled, None);
    let options = PERMISSIONS
        .iter()
        .copied()
        .filter(|(id, _)| !android || DevicePermission::parse(id).is_some_and(DevicePermission::is_android_supported));
    let permission = DrawerSelect {
        key: "tools-permission",
        label: "Permission",
        which: ToolsSelect::Permission,
        options: options.collect(),
        value: option_of(PERMISSIONS, Some(ui.tools.permission), DevicePermission::parse),
        placeholder: "Unknown",
        disabled,
    };
    let permission = drawer_select::<H>(
        host,
        &permission,
        Rc::new(|h: &mut H, id: &str, _tx: &mut Tx| {
            if let Some(permission) = DevicePermission::parse(id) {
                h.devices_ui_mut().tools.permission = permission;
            }
        }),
    );
    let mut actions = actions_row().flex_wrap().child(permission);
    let unavailable = disabled || (typed(&ui.tools.permission_app).is_none() && ui.frontmost_app().is_none());
    // Android has no reset; a revoke returns a runtime permission to "ask".
    let decisions: &[(DevicePermissionDecision, &str, &str)] = &[
        (DevicePermissionDecision::Grant, "tools-permission-grant", "Grant"),
        (DevicePermissionDecision::Revoke, "tools-permission-revoke", "Revoke"),
        (DevicePermissionDecision::Reset, "tools-permission-reset", "Reset"),
    ];
    for (decision, key, label) in decisions.iter().copied() {
        let reset = decision == DevicePermissionDecision::Reset;
        if reset && android {
            continue;
        }
        let button = tools
            .button::<H>(key, label)
            .variant(if reset { Variant::Transparent } else { Variant::Muted })
            .disabled(unavailable)
            .on_press(move |h, tx| {
                let ui = h.devices_ui();
                let Some(app_id) = typed(&ui.tools.permission_app).or_else(|| ui.frontmost_app()) else {
                    return;
                };
                let permission = ui.tools.permission;
                start_shown_device_action(
                    h,
                    DeviceActionKind::SetPermission { permission, decision, app_id },
                    None,
                    tx,
                );
            });
        actions = actions.child(button.build(p, t));
    }
    tools_section("device-tools-permissions", "Permissions", p, t).child(app.w_full()).child(actions)
}

fn push_section<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>, disabled: bool) -> El {
    let (p, t) = (tools.p, tools.t);
    let ui = host.devices_ui();
    let no_app = ui.frontmost_app().is_none();
    let disabled = disabled || no_app;
    let field = tools_input!(
        host,
        "tools-push-text",
        "Notification text",
        PushText,
        push_text,
        "Alert text",
        disabled,
        Some(send_typed_push::<H>)
    );
    let empty = disabled || typed(&ui.tools.push_text).is_none();
    let section = tools_section("device-tools-push", "Push notification", p, t).child(
        actions_row().child(field.grow(1.0).min_w(0.0)).child(tool_button::<H>(
            tools,
            "tools-send-push",
            "Send",
            empty,
            send_typed_push::<H>,
        )),
    );
    if no_app {
        return section.child(note("Open an app first. The notification goes to the frontmost app.", p, t));
    }
    section
}

/// `duoFoldLabel`: a half fold opens a vertical phone like a book, and a horizontal one like a laptop.
pub fn duo_fold_label(fold: DuoFold, phone_vertical: bool) -> &'static str {
    match fold {
        DuoFold::Closed => "Closed",
        DuoFold::Open => "Open",
        DuoFold::Half if phone_vertical => "Book",
        DuoFold::Half => "Laptop",
    }
}

/// `duoFoldCommands`: fold shapes move only the hinge. Leaving a stand first turns the device back
/// to how it was held, read in the frame of the display it rests on, then folds.
pub fn duo_fold_commands(angle: f64, stand: bool, stand_vertical: bool, screen_id: Option<u32>) -> Vec<DuoCommand> {
    let fold = DuoCommand::Angle(angle);
    if !stand {
        return vec![fold];
    }
    vec![DuoCommand::Orientation(duo_hold_orientation(stand_vertical, screen_id)), fold]
}

macro_rules! glyph {
    ($name:literal, $width:literal, $body:literal) => {
        Icon {
            name: $name,
            view: 24.0,
            body: concat!(
                r#"<g fill="none" stroke="currentColor" stroke-width=""#,
                $width,
                r#"" stroke-linecap="round" stroke-linejoin="round">"#,
                $body,
                "</g>"
            ),
        }
    };
}

/// `DeviceDuoGlyph`: each fold drawn for a vertical phone, and turned a quarter for a horizontal one.
pub fn duo_fold_icon(fold: DuoFold, phone_vertical: bool) -> &'static Icon {
    match (fold, phone_vertical) {
        (DuoFold::Closed, true) => &DUO_CLOSED,
        (DuoFold::Closed, false) => &DUO_CLOSED_TURNED,
        (DuoFold::Half, true) => &DUO_HALF,
        (DuoFold::Half, false) => &DUO_HALF_TURNED,
        (DuoFold::Open, true) => &DUO_OPEN,
        (DuoFold::Open, false) => &DUO_OPEN_TURNED,
    }
}

static DUO_CLOSED: Icon = glyph!(
    "duo-closed",
    "1.8",
    r#"<rect x="7" y="3.5" width="10" height="17" rx="2.6"/><circle cx="12" cy="6.4" r="0.85" fill="currentColor" stroke="none"/>"#
);
static DUO_CLOSED_TURNED: Icon = glyph!(
    "duo-closed-turned",
    "1.8",
    r#"<rect x="3.5" y="7" width="17" height="10" rx="2.6"/><circle cx="17.6" cy="12" r="0.85" fill="currentColor" stroke="none"/>"#
);
static DUO_HALF: Icon =
    glyph!("duo-half", "1.8", r#"<path d="M12 6.5v11M12 6.5 4.5 4v16l7.5-2.5M12 6.5 19.5 4v16L12 17.5"/>"#);
static DUO_HALF_TURNED: Icon =
    glyph!("duo-half-turned", "1.8", r#"<path d="M17.5 12h-11M17.5 12 20 4.5H4l2.5 7.5M17.5 12 20 19.5H4L6.5 12"/>"#);
static DUO_OPEN: Icon = glyph!(
    "duo-open",
    "1.8",
    r#"<rect x="3" y="6" width="18" height="12" rx="2.4"/><path d="M12 8.5v7" stroke-dasharray="1.6 1.8"/>"#
);
static DUO_OPEN_TURNED: Icon = glyph!(
    "duo-open-turned",
    "1.8",
    r#"<rect x="6" y="3" width="12" height="18" rx="2.4"/><path d="M8.5 12h7" stroke-dasharray="1.6 1.8"/>"#
);
static DUO_LAPTOP: Icon = glyph!("duo-laptop", "1.8", r#"<path d="M4.5 17.5h13.5M4.5 17.5 6.5 5.5"/>"#);
static DUO_TENT: Icon = glyph!("duo-tent", "1.8", r#"<path d="M12 5.5 5.5 18.5M12 5.5l6.5 13"/>"#);
static ANDROID_FOLDED: Icon = glyph!("android-folded", "2", r#"<path d="M5 17h14M5 14h14"/>"#);
static ANDROID_UNFOLDED: Icon = glyph!(
    "android-unfolded",
    "2",
    r#"<path d="M3 15h8.4M12.6 15H21"/><circle cx="12" cy="15" r="0.9" fill="currentColor" stroke="none"/>"#
);

struct Glyph<'a> {
    key: &'a str,
    label: &'a str,
    art: &'static Icon,
}

fn glyph_button<H: DevicesHost>(
    tools: &DeviceTools<'_>,
    glyph: &Glyph<'_>,
    (pressed, disabled): (bool, bool),
    press: impl Fn(&mut H, &mut Tx) + 'static,
) -> El {
    Button::<H>::new(glyph.key, glyph.label)
        .aria_label(glyph.label)
        .variant(if pressed { Variant::Muted } else { Variant::Transparent })
        .size(Size::Small)
        .icon(glyph.art)
        .icon_size(18.0)
        .icon_only()
        .reduced(tools.reduced)
        .pressed(pressed)
        .disabled(disabled)
        .on_press(press)
        .build(tools.p, tools.t)
}

fn fold_bar(key: &str, label: &str) -> El {
    col().key(key.to_owned()).role("group").label(label.to_owned()).gap(8.0).items_center()
}

/// `.device-duo-group`.
fn fold_group(label: &str, tools: &DeviceTools<'_>) -> El {
    let p = tools.p;
    let group = col().role("group").label(label.to_owned()).gap(2.0).padding(3.0).radius(RADII.pill).fill(p.popover);
    p.elevation.control.iter().fold(group, |group, shadow| group.box_shadow(aiden_ui::pal::to_shadow(shadow)))
}

/// The refusal of the last fold command, as an icon whose text only a screen reader gets.
fn fold_error(key: &str, error: &str, tools: &DeviceTools<'_>) -> El {
    icon(&lucide::CIRCLE_ALERT, 16.0)
        .key(key.to_owned())
        .role("alert")
        .label(error.to_owned())
        .color(tools.p.status(Tone::Red).ink)
}

/// The iPhone Duo's fold shapes and stands (`DeviceDuoControls`). Renders nothing for other devices.
pub(crate) fn device_duo_controls<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> Option<El> {
    let ui = host.devices_ui();
    let screen = ui.duo_screen?;
    let reported = duo_fold_state(&screen);
    let settled = ui.duo_hold.settled_vertical.unwrap_or(reported.phone_vertical);
    let stand_vertical = ui.duo_hold.stand_vertical.unwrap_or(settled);
    let stand = reported.stand;
    let phone_vertical = if stand { stand_vertical } else { settled };
    let enabled = ui.input_connected && tools.streaming;
    // Folding out of a stand sends the rotation back, then the fold, and only one command can
    // wait. Hold the fold buttons until a stand, or anything queued on one, has landed.
    let fold_waits = ui.duo.pending && (stand || matches!(ui.duo.requested, Some(DuoCommand::Pose(_))));
    let mut shapes = fold_group("Fold shape", tools);
    for (fold, key, angle) in [
        (DuoFold::Closed, "duo-fold-closed", 0.0),
        (DuoFold::Half, "duo-fold-half", 90.0),
        (DuoFold::Open, "duo-fold-open", 180.0),
    ] {
        let label = duo_fold_label(fold, phone_vertical);
        let art = duo_fold_icon(fold, phone_vertical);
        shapes = shapes.child(glyph_button::<H>(
            tools,
            &Glyph { key, label, art },
            (!stand && reported.fold == fold, !enabled || fold_waits),
            move |h, tx| {
                h.on_duo_commands(&duo_fold_commands(angle, stand, stand_vertical, screen.screen_id), tx);
            },
        ));
    }
    let mut stands = fold_group("Device stance", tools);
    for (pose, key, label, art) in [
        (DuoPose::Laptop, "duo-stand-laptop", "Laptop stand", &DUO_LAPTOP),
        (DuoPose::Tent, "duo-stand-tent", "Tent stand", &DUO_TENT),
    ] {
        stands = stands.child(glyph_button::<H>(
            tools,
            &Glyph { key, label, art },
            (screen.hinge_pose == Some(pose), !enabled),
            move |h, tx| {
                // Stands rotate the device. Folding out of one returns it to how it was held before.
                if !stand {
                    h.devices_ui_mut().duo_hold.stand_vertical = Some(settled);
                }
                h.on_duo_commands(&[DuoCommand::Pose(pose)], tx);
            },
        ));
    }
    let mut bar = fold_bar("device-duo-controls", "iPhone Duo hinge").child(shapes).child(stands);
    if let Some(error) = &ui.duo.error {
        bar = bar.child(fold_error("device-duo-error", error, tools));
    }
    Some(bar)
}

/// Fold and Unfold for an Android foldable emulator (`DeviceAndroidFoldControls`). Renders nothing
/// for an emulator without a hinge.
pub(crate) fn device_android_fold_controls<H: DevicesHost>(host: &H, tools: &DeviceTools<'_>) -> Option<El> {
    let ui = host.devices_ui();
    let enabled = tools.streaming && ui.input_connected;
    let fold = &ui.android_fold;
    let state = fold.fold.as_ref().filter(|state| state.supported)?;
    let mut group = fold_group("Fold posture", tools);
    for (posture, key, label, art) in [
        (FoldPosture::Closed, "android-fold-closed", "Fold device", &ANDROID_FOLDED),
        (FoldPosture::Opened, "android-fold-opened", "Unfold device", &ANDROID_UNFOLDED),
    ] {
        let (host_id, device_id) = tools.device.clone();
        group = group.child(glyph_button::<H>(
            tools,
            &Glyph { key, label, art },
            (state.posture == Some(posture), fold.pending || !enabled),
            move |h, tx| {
                let posture = posture.as_str().to_owned();
                let (host_id, device_id) = (host_id.clone(), device_id.clone());
                h.on_device_command(DevicesCommand::SetAndroidFold { host_id, device_id, posture }, tx);
            },
        ));
    }
    let mut bar = fold_bar("device-android-fold-controls", "Android fold controls").busy(fold.pending).child(group);
    if let Some(error) = &fold.error {
        bar = bar.child(fold_error("device-android-fold-error", error, tools));
    }
    Some(bar)
}

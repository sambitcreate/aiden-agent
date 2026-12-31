//! The `BrowserSettings` dialog (`renderer/components/browser-settings.tsx`).

use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_browser::types::{
    BROWSER_VIEWPORT_PRESETS, BrowserAgentAccess, BrowserAgentAccessOverride, BrowserAppearance, BrowserProfile,
    BrowserProfileKind, BrowserState, BrowserViewport, BrowserViewportMode,
};
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, SelectSize, field_error, field_error_key, input_described, input_submitting};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, alert_dialog, dialog, dialog_footer,
};
use aiden_ui::components::settings::{
    Chrome, DisclosureVariant, FieldLayout, FieldSetHead, SettingsDisclosureExtras, field, field_rows, field_set_with,
    settings_disclosure_with,
};
use aiden_ui::components::text::callout_box;
use aiden_ui::pal::Tone;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, TextEdit, Tx, col, row, text};

use super::{BROWSER_SETTINGS_DIALOG_KEY, BrowserLiveGuard, SelectOption, browser_select_guarded, link_opening_label};
use crate::host::{BrowserHost, BrowserPanelCommand, BrowserUiState};

const DIMENSIONS_KEY: &str = "browser-default-dimensions";
const DIMENSIONS_ERROR: &str = "Enter width and height between 240 and 3840 px.";

struct Kit {
    m: Motion,
    p: Pal,
    t: Type,
    reduced: bool,
}

impl Kit {
    /// A row of a set: its label and description, and the control at its end.
    fn row(&self, key: &str, label: &str, description: Option<&str>, control: El) -> El {
        field(key, label, description, control, FieldLayout::Trailing, Chrome::Default, &self.p, &self.t)
    }

    /// A row whose text fields fill the wider column.
    fn wide_row(&self, key: &str, label: &str, control: El) -> El {
        field(key, label, None, control, FieldLayout::Split, Chrome::Default, &self.p, &self.t)
    }

    fn set(&self, key: &str, title: &str, rows: Vec<El>) -> El {
        let head = FieldSetHead::default();
        field_set_with(key, title, head, None, rows, Chrome::Default, &self.p, &self.t).mb(0.0)
    }

    fn fold<H: BrowserHost>(
        &self,
        key: &str,
        (title, summary): (&str, &str),
        open: bool,
        body: El,
        toggle: impl Fn(&mut H) + 'static,
    ) -> El {
        let extras =
            SettingsDisclosureExtras { variant: DisclosureVariant::Inset, ..SettingsDisclosureExtras::default() };
        let (p, t) = (&self.p, &self.t);
        settings_disclosure_with(key, title, Some(summary), None, extras, open, body, toggle, Chrome::Default, p, t)
    }

    /// A `Select` named by its row, `w-48`; its list goes into `popups`.
    fn select<H: BrowserHost>(
        &self,
        (ui, popups): (&BrowserUiState, &mut Vec<El>),
        (key, label, width): (&'static str, &str, f32),
        value: &str,
        options: Vec<SelectOption>,
        guard: Option<&'static str>,
        on_change: impl Fn(&mut H, &str, &mut Tx) + 'static,
    ) -> El {
        let size = (width, SelectSize::Default);
        let (m, p, t) = (&self.m, &self.p, &self.t);
        browser_select_guarded::<H>(ui, popups, key, label, size, value, options, guard, on_change, m, p, t)
    }
}

fn options<const N: usize>(list: [(&str, &str); N]) -> Vec<SelectOption> {
    list.map(|(value, label)| (value.to_owned(), label.to_owned())).to_vec()
}

fn focus_profile_name<H: BrowserHost>(h: &mut H, on: bool) {
    set_focus(h, "browser-settings-profile-name", on);
}
fn focus_new_profile<H: BrowserHost>(h: &mut H, on: bool) {
    set_focus(h, "browser-new-profile-input", on);
}
fn focus_default_width<H: BrowserHost>(h: &mut H, on: bool) {
    set_focus(h, "browser-default-width", on);
    if !on {
        save_default_size(h);
    }
}
fn focus_default_height<H: BrowserHost>(h: &mut H, on: bool) {
    set_focus(h, "browser-default-height", on);
    if !on {
        save_default_size(h);
    }
}
fn set_focus<H: BrowserHost>(h: &mut H, key: &'static str, on: bool) {
    let ui = h.browser_ui_mut();
    if on {
        ui.settings_focus = Some(key);
    } else if ui.settings_focus == Some(key) {
        ui.settings_focus = None;
    }
}

/// `Number(text)` for the size fields (blank or non-numeric → not a valid size).
pub(crate) fn size_value(edit: &rune::TextEdit) -> Option<u32> {
    edit.text.trim().parse::<f64>().ok().filter(|v| v.fract() == 0.0 && *v >= 0.0).map(|v| v as u32)
}

/// The size in the fields, if a viewport can have it (`defaultSizeValid`).
fn default_size(ui: &BrowserUiState) -> Option<(u32, u32)> {
    let size = (size_value(&ui.default_width)?, size_value(&ui.default_height)?);
    aiden_browser::ui_state::valid_browser_viewport(size.0, size.1).then_some(size)
}

/// `saveDefaultSize`: a valid width × height becomes the responsive default viewport.
fn save_default_size<H: BrowserHost>(h: &mut H) {
    let ui = h.browser_ui();
    let Some((width, height)) = default_size(ui) else { return };
    h.on_browser_command_sync(BrowserPanelCommand::SetDefaultViewport(BrowserViewport {
        mode: BrowserViewportMode::Responsive,
        width,
        height,
        device_name: None,
        ratio_locked: None,
    }));
}

/// `operate({ action: "profile_rename" })` when the name is set and changed.
fn rename_profile<H: BrowserHost>(h: &mut H, tx: &mut Tx) {
    let Some(state) = h.browser_state() else { return };
    let Some(profile) = h.browser_ui().managed_profile(state) else { return };
    let (id, current) = (profile.id.clone(), profile.name.clone());
    let name = h.browser_ui().profile_name.text.trim().to_owned();
    if name.is_empty() || name == current || h.browser_ui().settings_busy {
        return;
    }
    h.browser_ui_mut().settings_busy = true;
    h.on_browser_command(BrowserPanelCommand::ProfileRename { profile_id: id, name }, tx);
    h.browser_ui_mut().settings_busy = false;
}

/// `operate({ action: "profile_create" })`; a created profile clears the field.
fn add_profile<H: BrowserHost>(h: &mut H, tx: &mut Tx) {
    let name = h.browser_ui().new_profile_name.text.trim().to_owned();
    if name.is_empty() || h.browser_ui().settings_busy {
        return;
    }
    h.browser_ui_mut().settings_busy = true;
    h.on_browser_command(BrowserPanelCommand::ProfileCreate { name }, tx);
    let ui = h.browser_ui_mut();
    ui.settings_busy = false;
    if ui.error.is_none() {
        ui.new_profile_name = rune::TextEdit::new("");
    }
}

/// Renders the `BrowserSettings` modal dialog (`renderer/components/browser-settings.tsx`), with
/// its "Delete the … profile?" `AlertDialog` above it while that is open.
pub fn browser_settings_dialog<H: BrowserHost>(host: &H, state: &BrowserState, viewport: (f32, f32)) -> Option<El> {
    let ui = host.browser_ui();
    if !ui.settings_open {
        return None;
    }
    let (p, t, reduced) = host.browser_kit();
    let kit = Kit { m: Motion::new(reduced), p, t, reduced };
    let mut popups: Vec<El> = Vec::new();
    // `.browser-settings`: the dialog's own body scrolls it.
    let mut body = col().w_full().gap(20.0).py(4.0);
    if let Some(error) = &ui.error {
        // `<Callout color="red" role="alert" className="text-small">`.
        let words = text(error.clone()).font(kit.t.small).color(kit.p.status(Tone::Red).ink).min_w(0.0).wrap();
        body = body.child(callout_box(Some(Tone::Red), &kit.p).role("alert").child(words));
    }
    body = body
        .child(new_tabs_set::<H>(ui, state, &mut popups, &kit))
        .child(access_set::<H>(ui, state, &mut popups, &kit))
        .child(profiles_set::<H>(ui, state, &mut popups, &kit));

    let dstate = DialogState::new();
    let footer = dialog_footer(
        DialogActions {
            key: BROWSER_SETTINGS_DIALOG_KEY,
            cancel_label: Some("Done"),
            confirm_label: None,
            confirm_hidden: true,
            confirm_disabled: false,
            confirm_destructive: false,
            on_cancel: Box::new(|h: &mut H, _| h.browser_ui_mut().settings_open = false),
            on_confirm: Box::new(|_, _| {}),
        },
        &dstate,
        &kit.p,
        &kit.t,
    );
    let settings = dialog::<H>(
        DialogFrame {
            key: BROWSER_SETTINGS_DIALOG_KEY,
            title: "Browser settings",
            description: Some("Browser preferences apply to new tabs opened by you or Aiden."),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &dstate,
        body,
        Some(footer),
        |h: &mut H, _| h.browser_ui_mut().settings_open = false,
        &kit.m,
        &kit.p,
        &kit.t,
    );
    let alert = ui.managed_profile(state).filter(|_| ui.delete_profile_open);
    if popups.is_empty() && alert.is_none() {
        return Some(settings);
    }
    let mut root = rune::el().absolute(0.0, 0.0).size(viewport.0, viewport.1).child(settings);
    for popup in popups {
        root = root.child(popup);
    }
    if let Some(profile) = alert {
        root = root.child(delete_profile_alert::<H>(&profile.id, &profile.name, ui.settings_busy, viewport, &kit));
    }
    Some(root)
}

fn set_viewport<H: BrowserHost>(h: &mut H, value: &str, tx: &mut Tx) {
    let preset = BROWSER_VIEWPORT_PRESETS.iter().find(|preset| preset.name == value);
    let mode = if value == "fill" { BrowserViewportMode::Fill } else { BrowserViewportMode::Responsive };
    let viewport = BrowserViewport {
        mode,
        width: preset.map_or(1280, |preset| preset.width),
        height: preset.map_or(720, |preset| preset.height),
        device_name: preset.map(|preset| preset.name.to_owned()),
        ratio_locked: None,
    };
    h.on_browser_command(BrowserPanelCommand::SetDefaultViewport(viewport), tx);
}

/// `FieldSet title="New tabs"`.
fn new_tabs_set<H: BrowserHost>(ui: &BrowserUiState, state: &BrowserState, popups: &mut Vec<El>, kit: &Kit) -> El {
    let defaults = &state.defaults;
    let profiles = state.profiles.iter().filter(|item| item.kind != BrowserProfileKind::Incognito);
    let mut rows = vec![kit.row(
        "browser-settings-profile-row",
        "Profile",
        None,
        kit.select::<H>(
            (ui, popups),
            ("browser-settings-profile", "Profile", 192.0),
            &defaults.profile_id,
            profiles.map(|item| (item.id.clone(), item.name.clone())).collect(),
            None,
            |h, v, tx| h.on_browser_command(BrowserPanelCommand::SetDefaultProfile(v.to_owned()), tx),
        ),
    )];
    let responsive = defaults.viewport.mode == BrowserViewportMode::Responsive;
    let device = defaults.viewport.device_name.as_deref().unwrap_or("responsive");
    let mut viewports = options([("fill", "Fit panel"), ("responsive", "Responsive")]);
    viewports.extend(BROWSER_VIEWPORT_PRESETS.iter().map(|d| (d.name.to_owned(), d.name.to_owned())));
    rows.push(kit.row(
        "browser-settings-viewport-row",
        "Viewport",
        None,
        kit.select::<H>(
            (ui, popups),
            ("browser-settings-viewport", "Viewport", 192.0),
            if responsive { device } else { "fill" },
            viewports,
            None,
            set_viewport,
        ),
    ));
    if responsive {
        rows.push(kit.wide_row("browser-default-dimensions-row", "Dimensions", dimensions::<H>(ui, state, kit)));
    }
    let appearance = defaults.appearance;
    let looks = [
        ("system", "System", BrowserAppearance::System),
        ("light", "Light", BrowserAppearance::Light),
        ("dark", "Dark", BrowserAppearance::Dark),
    ];
    let (look, look_label) =
        looks.iter().find(|(.., each)| *each == appearance).map_or(("system", "System"), |(v, l, _)| (*v, *l));
    let percent = |zoom: f64| format!("{}%", (zoom * 100.0).round());
    let summary = format!(
        "{look_label} · {} · {} fps · {}",
        percent(defaults.zoom),
        defaults.recording_fps,
        link_opening_label(defaults.link_opening)
    );
    let shown = vec![
        kit.row(
            "browser-settings-appearance-row",
            "Appearance",
            None,
            kit.select::<H>(
                (ui, popups),
                ("browser-settings-appearance", "Appearance", 192.0),
                look,
                options(looks.map(|(v, l, _)| (v, l))),
                None,
                move |h, v, tx| {
                    if let Some((.., look)) = looks.iter().find(|(value, ..)| *value == v) {
                        h.on_browser_command(BrowserPanelCommand::SetDefaultAppearance(*look), tx);
                    }
                },
            ),
        ),
        kit.row(
            "browser-settings-zoom-row",
            "Zoom",
            None,
            kit.select::<H>(
                (ui, popups),
                ("browser-settings-zoom", "Zoom", 192.0),
                &defaults.zoom.to_string(),
                ZOOMS.iter().map(|zoom| (zoom.to_string(), percent(*zoom))).collect(),
                None,
                |h, v, tx| {
                    if let Ok(zoom) = v.parse::<f64>() {
                        h.on_browser_command(BrowserPanelCommand::SetDefaultZoom(zoom), tx);
                    }
                },
            ),
        ),
        kit.row(
            "browser-settings-fps-row",
            "Recording frame rate",
            None,
            kit.select::<H>(
                (ui, popups),
                ("browser-settings-fps", "Recording frame rate", 192.0),
                &defaults.recording_fps.to_string(),
                options([("30", "30 fps"), ("60", "60 fps")]),
                None,
                |h, v, tx| {
                    if let Ok(fps) = v.parse::<u32>() {
                        h.on_browser_command(BrowserPanelCommand::SetRecordingFps(fps), tx);
                    }
                },
            ),
        ),
        kit.row(
            "browser-settings-links-row",
            "Open links in",
            Some("Applies globally and shares the Settings → Preferences → Links setting."),
            kit.select::<H>(
                (ui, popups),
                ("browser-settings-links", "Open links in", 192.0),
                match defaults.link_opening {
                    BrowserLinkOpening::Ask => "ask",
                    BrowserLinkOpening::Browser => "browser",
                    BrowserLinkOpening::External => "external",
                },
                [
                    ("ask", BrowserLinkOpening::Ask),
                    ("browser", BrowserLinkOpening::Browser),
                    ("external", BrowserLinkOpening::External),
                ]
                .map(|(value, opening)| (value.to_owned(), link_opening_label(opening).to_owned()))
                .to_vec(),
                None,
                |h, v, tx| {
                    let next = match v {
                        "browser" => BrowserLinkOpening::Browser,
                        "external" => BrowserLinkOpening::External,
                        _ => BrowserLinkOpening::Ask,
                    };
                    h.on_browser_command(BrowserPanelCommand::SetLinkOpening(next), tx);
                },
            ),
        ),
    ];
    rows.push(kit.fold::<H>(
        "browser-settings-display",
        ("Display & links", &summary),
        ui.settings_display_open,
        col().w_full().children(field_rows(shown, &kit.p)),
        |h| h.browser_ui_mut().settings_display_open = !h.browser_ui().settings_display_open,
    ));
    kit.set("browser-settings-new-tabs", "New tabs", rows)
}

const ZOOMS: [f64; 17] = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];

/// The default viewport's width and height, with one error for both while no viewport can have them.
fn dimensions<H: BrowserHost>(ui: &BrowserUiState, state: &BrowserState, kit: &Kit) -> El {
    let (p, t) = (&kit.p, &kit.t);
    let valid = default_size(ui).is_some();
    let size_input = |key: &'static str,
                      label: &str,
                      edit: &TextEdit,
                      access: fn(&mut H) -> &mut TextEdit,
                      set: fn(&mut H, bool)| {
        let focus = Focus { focused: ui.settings_focus == Some(key), set };
        let submit: Option<fn(&mut H, &mut Tx)> = Some(|h, _| save_default_size(h));
        let error = field_error_key(DIMENSIONS_KEY);
        input_described::<H>(&error, key, label, edit, access, "", (!valid, false), focus, submit, p, t)
            .grow(1.0)
            .min_w(0.0)
            .pl(7.0)
            .pr(4.0)
    };
    let current = state.defaults.viewport.clone();
    let rotate = Button::<H>::new("browser-default-rotate", "Rotate default viewport")
        .size(Size::Small)
        .variant(Variant::Transparent)
        .icon(&lucide::ROTATE_CW)
        .icon_only()
        .reduced(kit.reduced)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            let mut viewport = current.clone();
            std::mem::swap(&mut viewport.width, &mut viewport.height);
            h.on_browser_command(BrowserPanelCommand::SetDefaultViewport(viewport), tx);
        })
        .build(p, t);
    // `.browser-default-dimensions`: gap 5.
    let fields = row()
        .key(DIMENSIONS_KEY)
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(5.0)
        .child(size_input(
            "browser-default-width",
            "Default viewport width",
            &ui.default_width,
            |h| &mut h.browser_ui_mut().default_width,
            focus_default_width::<H>,
        ))
        .child(text("×").font(t.small).color(p.text2).a11y_hidden())
        .child(size_input(
            "browser-default-height",
            "Default viewport height",
            &ui.default_height,
            |h| &mut h.browser_ui_mut().default_height,
            focus_default_height::<H>,
        ))
        .child(rotate);
    let mut control = col().w_full().min_w(0.0).gap(6.0).child(fields);
    if !valid {
        control = control.child(field_error(DIMENSIONS_KEY, DIMENSIONS_ERROR, p, t));
    }
    control
}

/// `FieldSet title="Aiden access"`. Browser access is the user's call: Live may not grant it, here
/// or in the portaled options.
fn access_set<H: BrowserHost>(ui: &BrowserUiState, state: &BrowserState, popups: &mut Vec<El>, kit: &Kit) -> El {
    let allowed_by_default = state.defaults.agent_access == BrowserAgentAccess::Allow;
    let auto_show = state.defaults.auto_show;
    const BY_DEFAULT: &str = "Allow Aiden to use browsers by default";
    const SHOW: &str = "Show the browser when Aiden uses it";
    let here = format!(
        "Aiden browser access is {} in this workspace.",
        if state.agent_access_allowed { "allowed" } else { "off" }
    );
    let choice = match state.agent_access_override {
        BrowserAgentAccessOverride::Inherit => "inherit",
        BrowserAgentAccessOverride::Allow => "allow",
        BrowserAgentAccessOverride::Off => "off",
    };
    let rows = vec![
        kit.row(
            "browser-settings-agent-default-row",
            BY_DEFAULT,
            None,
            switch::<H>(
                "browser-settings-agent-default",
                BY_DEFAULT,
                allowed_by_default,
                move |h| h.on_browser_command_sync(BrowserPanelCommand::SetDefaultAgentAccess(!allowed_by_default)),
                &kit.p,
            ),
        )
        .data(BrowserLiveGuard("you")),
        kit.row(
            "browser-settings-ws-access-row",
            "Access in this workspace",
            Some(&here),
            kit.select::<H>(
                (ui, popups),
                ("browser-settings-ws-access", "Access in this workspace", 192.0),
                choice,
                options([("inherit", "Use global default"), ("allow", "Allow"), ("off", "Off")]),
                Some("you"),
                |h, v, tx| {
                    let next = match v {
                        "allow" => BrowserAgentAccessOverride::Allow,
                        "off" => BrowserAgentAccessOverride::Off,
                        _ => BrowserAgentAccessOverride::Inherit,
                    };
                    h.on_browser_command(BrowserPanelCommand::SetWorkspaceAgentAccess(next), tx);
                },
            ),
        )
        .data(BrowserLiveGuard("you")),
        kit.row(
            "browser-settings-auto-show-row",
            SHOW,
            None,
            switch::<H>(
                "browser-settings-auto-show",
                SHOW,
                auto_show,
                move |h| h.on_browser_command_sync(BrowserPanelCommand::SetAutoShow(!auto_show)),
                &kit.p,
            ),
        ),
    ];
    kit.set("browser-settings-access", "Aiden access", rows)
}

/// `.browser-profile-edit`: a name and the buttons that use it.
fn profile_form(field: El, buttons: impl IntoIterator<Item = El>) -> El {
    row().w_full().min_w(0.0).items_center().gap(7.0).child(field.grow(1.0).min_w(0.0)).children(buttons)
}

/// `FieldSet title="Profiles"`.
fn profiles_set<H: BrowserHost>(ui: &BrowserUiState, state: &BrowserState, popups: &mut Vec<El>, kit: &Kit) -> El {
    let (p, t, reduced, busy) = (&kit.p, &kit.t, kit.reduced, ui.settings_busy);
    let managed = ui.managed_profile(state);
    let mut rows = vec![kit.row(
        "browser-settings-manage-profile-row",
        "Manage profile",
        Some("Each profile keeps its own cookies and website data. Incognito data is discarded when its tabs close."),
        kit.select::<H>(
            (ui, popups),
            ("browser-settings-manage-profile", "Manage profile", 192.0),
            managed.map_or("", |profile| profile.id.as_str()),
            state.profiles.iter().map(|item| (item.id.clone(), item.name.clone())).collect(),
            None,
            |h, v, _| h.browser_ui_mut().manage_profile(v),
        ),
    )];
    if let Some(profile) = managed.filter(|profile| profile.id != "default" && profile.id != "incognito") {
        let name = ui.profile_name.text.trim();
        let key = "browser-settings-profile-name";
        let name_field = input_submitting::<H>(
            key,
            "Profile name",
            &ui.profile_name,
            |h| &mut h.browser_ui_mut().profile_name,
            "",
            (false, false),
            Focus { focused: ui.settings_focus == Some(key), set: focus_profile_name::<H> },
            Some(rename_profile::<H>),
            p,
            t,
        );
        let rename = Button::<H>::new("browser-settings-rename-profile", "Rename")
            .size(Size::Small)
            .disabled(busy || name.is_empty() || name == profile.name)
            .reduced(reduced)
            .on_press(rename_profile::<H>)
            .build(p, t);
        let delete =
            Button::<H>::new(format!("browser-profile-del-{}", profile.id), format!("Delete {} profile", profile.name))
                .size(Size::Small)
                .icon(&lucide::TRASH_2)
                .icon_only()
                .disabled(busy)
                .reduced(reduced)
                .on_press(|h: &mut H, _| h.browser_ui_mut().delete_profile_open = true)
                .build(p, t);
        let form = profile_form(name_field, [rename, delete]).key("browser-profile-edit");
        rows.push(kit.wide_row("browser-settings-selected-profile-row", "Selected profile", form));
    }
    let key = "browser-new-profile-input";
    let new_name = input_submitting::<H>(
        key,
        "New profile name",
        &ui.new_profile_name,
        |h| &mut h.browser_ui_mut().new_profile_name,
        "New profile name",
        (false, false),
        Focus { focused: ui.settings_focus == Some(key), set: focus_new_profile::<H> },
        Some(add_profile::<H>),
        p,
        t,
    );
    let add = Button::<H>::new("browser-add-profile-btn", "Add profile")
        .size(Size::Small)
        .icon(&lucide::PLUS)
        .disabled(busy || ui.new_profile_name.text.trim().is_empty())
        .reduced(reduced)
        .on_press(add_profile::<H>)
        .build(p, t);
    rows.push(kit.wide_row("browser-settings-add-profile-row", "Add profile", profile_form(new_name, [add])));
    if let Some(profile) = managed.filter(|profile| profile.kind == BrowserProfileKind::Persistent) {
        let summary = if ui.import.message.is_empty() {
            format!("Copy cookies from another browser into {}", profile.name)
        } else {
            ui.import.message.clone()
        };
        let body = browser_import::<H>(ui, popups, profile, kit);
        rows.push(kit.fold::<H>(
            "browser-settings-import",
            ("Import browser cookies", &summary),
            ui.settings_import_open,
            body,
            |h| h.browser_ui_mut().settings_import_open = !h.browser_ui().settings_import_open,
        ));
    }
    kit.set("browser-settings-profiles", "Profiles", rows)
}

/// `.browser-import`: Import browser cookies… lists the profiles of other browsers
/// (`import_sources`); choosing one and Import into … copies its cookies into the managed
/// persistent profile (`import_cookies`). Listing never reads cookie values or credentials: only
/// the Import button does, and on macOS it may ask for the Keychain.
fn browser_import<H: BrowserHost>(
    ui: &BrowserUiState,
    popups: &mut Vec<El>,
    profile: &BrowserProfile,
    kit: &Kit,
) -> El {
    let (p, t, reduced, busy) = (&kit.p, &kit.t, kit.reduced, ui.settings_busy);
    let import = &ui.import;
    let small = |copy: String| text(copy).font(t.small).color(p.text2).wrap();
    let mut block = col().key("browser-import").w_full().items_start().gap(10.0).px(16.0).py(12.0).child(
        Button::<H>::new("browser-import-sources-btn", "Import browser cookies…")
            .size(Size::Small)
            .disabled(busy)
            .reduced(reduced)
            .on_press(|h: &mut H, tx: &mut Tx| {
                if h.browser_ui().settings_busy {
                    return;
                }
                h.browser_ui_mut().settings_busy = true;
                h.on_browser_command(BrowserPanelCommand::ImportSources, tx);
            })
            .build(p, t),
    );
    match import.sources.as_deref() {
        Some([]) => block = block.child(small("No supported browser profiles found.".to_owned())),
        Some(sources) => {
            let running = sources.iter().any(|source| source.id == import.source_id && source.running);
            let names = sources.iter().map(|source| {
                let note = if source.running { " (quit browser first)" } else { "" };
                (source.id.clone(), format!("{} — {}{note}", source.browser, source.profile))
            });
            let from = kit.select::<H>(
                (ui, popups),
                ("browser-import-source", "Source browser profile", 224.0),
                &import.source_id,
                names.collect(),
                None,
                |h, v, _| h.browser_ui_mut().import.source_id = v.to_owned(),
            );
            block = block.child(kit.row("browser-import-source-row", "Import from", None, from).px(0.0).py(8.0));
            let keychain = if cfg!(target_os = "macos") { " macOS may ask for Keychain access." } else { "" };
            block = block.child(small(format!(
                "Copy cookies into {}. Your source browser stays unchanged.{keychain}",
                profile.name
            )));
            if running {
                block = block.child(small(
                    "Quit the source browser, then click Import browser cookies again to refresh its status."
                        .to_owned(),
                ));
            }
            let label = if busy { "Importing…".to_owned() } else { format!("Import into {}", profile.name) };
            let (source_id, target) = (import.source_id.clone(), profile.id.clone());
            block = block.child(
                Button::<H>::new("browser-import-cookies-btn", label)
                    .size(Size::Small)
                    .disabled(busy || import.source_id.is_empty() || running)
                    .reduced(reduced)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        if h.browser_ui().settings_busy {
                            return;
                        }
                        h.browser_ui_mut().settings_busy = true;
                        let (source_id, profile_id) = (source_id.clone(), target.clone());
                        h.on_browser_command(BrowserPanelCommand::ImportCookies { source_id, profile_id }, tx);
                    })
                    .build(p, t),
            );
        }
        None => {}
    }
    if !import.message.is_empty() {
        block = block.child(small(import.message.clone()).key("browser-import-status").role("status"));
    }
    block
}

/// The profile delete confirmation (`AlertDialog`, `keepOpenOnConfirm`): Cancel closes it; Delete
/// profile runs `profile_delete`, and [`crate::host::BrowserUiState::profile_delete_ended`] closes it.
fn delete_profile_alert<H: BrowserHost>(
    profile_id: &str,
    name: &str,
    busy: bool,
    viewport: (f32, f32),
    Kit { m, p, t, .. }: &Kit,
) -> El {
    let mut state = DialogState::new();
    state.open = true;
    state.busy = busy;
    let id = profile_id.to_owned();
    let footer = dialog_footer(
        DialogActions {
            key: "browser-delete-profile",
            cancel_label: None,
            confirm_label: Some(if busy { "Deleting…" } else { "Delete profile" }),
            confirm_hidden: false,
            confirm_disabled: false,
            confirm_destructive: true,
            on_cancel: Box::new(|h: &mut H, _| h.browser_ui_mut().delete_profile_open = false),
            on_confirm: Box::new(move |h: &mut H, tx: &mut Tx| {
                h.browser_ui_mut().settings_busy = true;
                h.on_browser_command(BrowserPanelCommand::ProfileDelete { profile_id: id.clone() }, tx);
            }),
        },
        &state,
        p,
        t,
    );
    let title = format!("Delete the {name} profile?");
    alert_dialog::<H>(
        AlertFrame {
            key: "browser-delete-profile",
            title: &title,
            description: Some(
                "Its cookies, sign-ins, cache and website data are erased, and any tabs using it close. This can’t be undone.",
            ),
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        None,
        footer,
        |h: &mut H, _| h.browser_ui_mut().delete_profile_open = false,
        m,
        p,
        t,
    )
}

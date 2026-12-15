//! `LinksSettings` (`renderer/components/settings/links-settings.tsx`) and `BrowserSettings`
//! (`renderer/components/browser-settings.tsx`).

use std::rc::Rc;

use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_browser::types::{BrowserAgentAccess, BrowserAgentAccessOverride, BrowserState};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::Motion;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::checkbox;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    alert_dialog, dialog, dialog_footer, menu,
};
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::{Pal, Type};
use rune::{Align, El, Tx, col, row, text};

use crate::host::{BrowserHost, BrowserPanelCommand};

/// Key for the LinksSettings combobox trigger.
pub const LINKS_SELECT_KEY: &str = "links-opening-select";
/// Key for the LinksSettings menu overlay.
pub const LINKS_SELECT_MENU_KEY: &str = "links-opening-menu";
/// Key for the BrowserSettings dialog.
pub const BROWSER_SETTINGS_DIALOG_KEY: &str = "browser-settings-dialog";

/// Live app-control guard attached to guarded browser settings controls and their portaled
/// option lists (`data-live-guard`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrowserLiveGuard(pub &'static str);

/// The nearest `data-live-guard` value on a hit-tested browser settings element or its ancestors.
pub fn picked_live_guard(picked: &rune::Picked) -> Option<&'static str> {
    picked.data::<BrowserLiveGuard>().map(|g| g.0)
}

/// Human-readable label for a [`BrowserLinkOpening`] value.
pub const fn link_opening_label(value: BrowserLinkOpening) -> &'static str {
    match value {
        BrowserLinkOpening::Ask => "Ask each time",
        BrowserLinkOpening::Browser => "Aiden browser",
        BrowserLinkOpening::External => "System browser",
    }
}

/// Renders `LinksSettings` (`renderer/components/settings/links-settings.tsx`), used both
/// embedded inside Settings → Appearance (`embedded = true`: `"Open chat links in"`) and
/// standalone (`embedded = false`: `"Open links in"`).
#[allow(clippy::too_many_arguments, reason = "explicit settings props")]
pub fn links_settings<S: 'static>(
    value: Option<BrowserLinkOpening>,
    embedded: bool,
    is_mac: bool,
    menu_open: bool,
    highlighted: Option<usize>,
    on_toggle_menu: impl Fn(&mut S) + 'static,
    on_select: impl Fn(&mut S, BrowserLinkOpening, &mut Tx) + 'static,
    on_highlight: impl Fn(&mut S, Option<usize>) + 'static,
    on_dismiss: impl Fn(&mut S, &mut Tx) + 'static,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> (El, Option<El>) {
    let label = if embedded { "Open chat links in" } else { "Open links in" };
    let mod_key = if is_mac { "⌘" } else { "Ctrl" };
    let description =
        format!("Local dev servers always open in Aiden. {mod_key}-click a link to open it in the other browser.");
    let display = value.map(link_opening_label).unwrap_or("");
    let trigger = select_trigger(
        LINKS_SELECT_KEY,
        label,
        display,
        menu_open,
        (SelectSize::Small, value.is_none()),
        on_toggle_menu,
        p,
        t,
    );
    let control = field(
        "links-opening-field",
        label,
        Some(&description),
        trigger,
        FieldLayout::default(),
        Chrome::default(),
        p,
        t,
    );
    let overlay = menu_open.then(|| {
        let entries = vec![
            MenuEntry::Item(MenuItem::new("ask", "Ask each time")),
            MenuEntry::Item(MenuItem::new("browser", "Aiden browser")),
            MenuEntry::Item(MenuItem::new("external", "System browser")),
        ];
        menu::<S>(
            LINKS_SELECT_MENU_KEY,
            LINKS_SELECT_KEY,
            &entries,
            highlighted,
            MenuHandlers {
                select: Rc::new(move |s: &mut S, id: &str, tx: &mut Tx| {
                    let chosen = match id {
                        "browser" => BrowserLinkOpening::Browser,
                        "external" => BrowserLinkOpening::External,
                        _ => BrowserLinkOpening::Ask,
                    };
                    on_select(s, chosen, tx);
                }),
                highlight: Rc::new(on_highlight),
                dismiss: Box::new(on_dismiss),
            },
            &Motion::new(reduced),
            p,
            t,
        )
    });
    (control, overlay)
}

/// The `BrowserSettings` dialog as `BrowserPanel` mounts it: user panels only, and only with a
/// workspace browser state. Radix portals it to `<body>`, so hosts place the result in a
/// window-level layer with the window `viewport`, not inside the panel.
pub fn browser_settings_overlay<H: BrowserHost>(host: &H, viewport: (f32, f32)) -> Option<El> {
    if host.browser_variant() == crate::BrowserPanelVariant::Bot {
        return None;
    }
    browser_settings_dialog(host, host.browser_state()?, viewport)
}

/// One option of a BrowserSettings `Select`: `(value, label)`.
pub(crate) type SelectOption = (String, String);

/// A BrowserSettings `Select` (`renderer/components/ui.tsx` `Select`/`SelectTrigger`/
/// `SelectContent`/`SelectItem`): a `combobox` trigger `w-48` (or `w-56`), and while open a
/// `listbox` popover under it (`menuContentClass`: radius popover, popover fill, popover shadow,
/// `p-1`, `max-h-72`) whose `option` rows are menu items `pl-7` with a 14 pt check before the
/// selected one. `onValueChange` fires only for a different value, as Radix does.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn settings_select_guarded<H: BrowserHost>(
    ui: &crate::host::BrowserUiState,
    popups: &mut Vec<El>,
    key: &'static str,
    aria_label: &str,
    width: f32,
    value: &str,
    options: Vec<SelectOption>,
    live_guard: Option<&'static str>,
    on_change: impl Fn(&mut H, &str, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    browser_select_guarded::<H>(
        ui,
        popups,
        key,
        aria_label,
        (width, SelectSize::Default),
        value,
        options,
        live_guard,
        on_change,
        m,
        p,
        t,
    )
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn settings_select<H: BrowserHost>(
    ui: &crate::host::BrowserUiState,
    popups: &mut Vec<El>,
    key: &'static str,
    aria_label: &str,
    width: f32,
    value: &str,
    options: Vec<SelectOption>,
    on_change: impl Fn(&mut H, &str, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    settings_select_guarded::<H>(ui, popups, key, aria_label, width, value, options, None, on_change, m, p, t)
}

/// [`settings_select`] at a chosen trigger size (`SelectTrigger className="h-7 …"` is
/// [`SelectSize::Small`]); its listbox goes into `popups`, which the caller mounts at its root.
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub(crate) fn browser_select<H: BrowserHost>(
    ui: &crate::host::BrowserUiState,
    popups: &mut Vec<El>,
    key: &'static str,
    aria_label: &str,
    (width, size): (f32, SelectSize),
    value: &str,
    options: Vec<SelectOption>,
    on_change: impl Fn(&mut H, &str, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    browser_select_guarded::<H>(ui, popups, key, aria_label, (width, size), value, options, None, on_change, m, p, t)
}

#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
fn browser_select_guarded<H: BrowserHost>(
    ui: &crate::host::BrowserUiState,
    popups: &mut Vec<El>,
    key: &'static str,
    aria_label: &str,
    (width, size): (f32, SelectSize),
    value: &str,
    options: Vec<SelectOption>,
    live_guard: Option<&'static str>,
    on_change: impl Fn(&mut H, &str, &mut Tx) + 'static,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let open = ui.settings_select.as_deref() == Some(key);
    let shown = options.iter().find(|(v, _)| v == value).map_or("", |(_, l)| l.as_str()).to_owned();
    let trigger = select_trigger(
        key,
        aria_label,
        &shown,
        open,
        (size, false),
        move |h: &mut H| {
            let ui = h.browser_ui_mut();
            ui.settings_select = if ui.settings_select.as_deref() == Some(key) { None } else { Some(key.to_owned()) };
            ui.settings_select_highlight = None;
        },
        p,
        t,
    )
    .w(width);
    if !open {
        return trigger;
    }
    let close = |h: &mut H| {
        let ui = h.browser_ui_mut();
        ui.settings_select = None;
        ui.settings_select_highlight = None;
    };
    let mut list = col()
        .key(format!("{key}-listbox"))
        .role("listbox")
        .label(aria_label.to_owned())
        .min_w(width)
        .max_h(288.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(4.0)
        .anchored(key.to_owned(), rune::Side::Bottom, Align::Start, 6.0)
        .raise()
        .scroll(rune::ScrollSpec::default())
        .modal_tx(true, move |h: &mut H, _tx: &mut Tx| close(h));
    if let Some(guard) = live_guard {
        list = list.data(BrowserLiveGuard(guard));
    }
    for s in p.elevation.popover {
        list = list.box_shadow(aiden_ui::pal::to_shadow(s));
    }
    let on_change = Rc::new(on_change);
    for (i, (v, label)) in options.iter().enumerate() {
        let selected = v == value;
        let lit = ui.settings_select_highlight == Some(i);
        let (fill, ink) =
            if lit { (p.fill_accent.rest, p.fill_accent.foreground) } else { (aiden_ui::pal::CLEAR, p.text) };
        let mut item = row()
            .key(format!("{key}-option-{v}"))
            .role("option")
            .label(label.clone())
            .focus_selected(selected)
            .focusable(true)
            .no_focus_ring()
            .items_center()
            .min_h(28.0)
            .pl(28.0)
            .pr(8.0)
            .py(4.0)
            .radius(RADII.menu)
            .fill(fill)
            .child(text(label.clone()).font(t.regular).color(ink));
        if selected {
            item = item.child(
                rune::el()
                    .absolute(8.0, 0.0)
                    .h_full()
                    .items_center()
                    .child(rune::icon(&lucide::CHECK, 14.0).color(ink)),
            );
        }
        let (on_change, value_now, chosen) = (on_change.clone(), value.to_owned(), v.clone());
        item = item
            .on_press_tx(move |h: &mut H, tx: &mut Tx| {
                close(h);
                if chosen != value_now {
                    on_change(h, &chosen, tx);
                }
            })
            .on_hover_change(move |h: &mut H, inside: bool, _tx: &mut Tx| {
                h.browser_ui_mut().settings_select_highlight = if inside { Some(i) } else { None };
            });
        list = list.child(item);
    }
    // Radix portals `SelectContent` out of the dialog; an anchored Rune overlay escapes its
    // clipping ancestors only when it is attached at the root, so the dialog mounts it there.
    popups.push(aiden_ui::components::overlay::popup_motion(
        list,
        aiden_ui::components::overlay::PopupMotion::Popover(rune::Side::Bottom),
        m,
    ));
    trigger
}

/// `.browser-setting-row`: label (`text-secondary`, `ui-font-size - 1`) and its control apart.
fn setting_row(label: &str, control: El, p: &Pal, t: &Type) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .child(text(label.to_owned()).font(t.small).color(p.text2))
        .child(control)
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

/// `saveDefaultSize`: a valid width × height becomes the responsive default viewport.
fn save_default_size<H: BrowserHost>(h: &mut H) {
    let ui = h.browser_ui();
    let (Some(width), Some(height)) = (size_value(&ui.default_width), size_value(&ui.default_height)) else { return };
    if !aiden_browser::ui_state::valid_browser_viewport(width, height) {
        return;
    }
    h.on_browser_command_sync(BrowserPanelCommand::SetDefaultViewport(aiden_browser::types::BrowserViewport {
        mode: aiden_browser::types::BrowserViewportMode::Responsive,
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
    let m = Motion::new(reduced);
    let busy = ui.settings_busy;
    let mut popups: Vec<El> = Vec::new();

    let mut body = col().w_full().gap(24.0).pr(4.0);
    if let Some(err) = &ui.error {
        body = body.child(
            col()
                .role("alert")
                .w_full()
                .radius(RADII.control)
                .fill(p.status[1].surface)
                .px(10.0)
                .py(8.0)
                .child(text(err.clone()).font(t.small).color(p.status[1].ink).wrap()),
        );
    }

    let defaults = &state.defaults;
    let mut new_tabs = col().w_full().gap(10.0).child(text("New tabs").font(t.strong).color(p.text));
    let profile_options: Vec<SelectOption> = state
        .profiles
        .iter()
        .filter(|item| item.kind != aiden_browser::types::BrowserProfileKind::Incognito)
        .map(|item| (item.id.clone(), item.name.clone()))
        .collect();
    new_tabs = new_tabs.child(setting_row(
        "Profile",
        settings_select::<H>(
            ui,
            &mut popups,
            "browser-settings-profile",
            "Profile",
            192.0,
            &defaults.profile_id,
            profile_options,
            |h: &mut H, v: &str, tx: &mut Tx| {
                h.on_browser_command(BrowserPanelCommand::SetDefaultProfile(v.to_owned()), tx)
            },
            &m,
            &p,
            &t,
        ),
        &p,
        &t,
    ));
    let viewport_value = if defaults.viewport.mode == aiden_browser::types::BrowserViewportMode::Fill {
        "fill".to_owned()
    } else {
        defaults.viewport.device_name.clone().unwrap_or_else(|| "responsive".to_owned())
    };
    let mut viewport_options: Vec<SelectOption> =
        vec![("fill".to_owned(), "Fit panel".to_owned()), ("responsive".to_owned(), "Responsive".to_owned())];
    viewport_options
        .extend(aiden_browser::types::BROWSER_VIEWPORT_PRESETS.iter().map(|d| (d.name.to_owned(), d.name.to_owned())));
    new_tabs = new_tabs.child(setting_row(
        "Viewport",
        settings_select::<H>(
            ui,
            &mut popups,
            "browser-settings-viewport",
            "Viewport",
            192.0,
            &viewport_value,
            viewport_options,
            |h: &mut H, v: &str, tx: &mut Tx| {
                use aiden_browser::types::{BROWSER_VIEWPORT_PRESETS, BrowserViewport, BrowserViewportMode};
                let viewport = match BROWSER_VIEWPORT_PRESETS.iter().find(|d| d.name == v) {
                    Some(d) => BrowserViewport {
                        mode: BrowserViewportMode::Responsive,
                        width: d.width,
                        height: d.height,
                        device_name: Some(d.name.to_owned()),
                        ratio_locked: None,
                    },
                    None => BrowserViewport {
                        mode: if v == "fill" { BrowserViewportMode::Fill } else { BrowserViewportMode::Responsive },
                        width: 1280,
                        height: 720,
                        device_name: None,
                        ratio_locked: None,
                    },
                };
                h.on_browser_command(BrowserPanelCommand::SetDefaultViewport(viewport), tx);
            },
            &m,
            &p,
            &t,
        ),
        &p,
        &t,
    ));
    if defaults.viewport.mode == aiden_browser::types::BrowserViewportMode::Responsive {
        let valid = matches!(
            (size_value(&ui.default_width), size_value(&ui.default_height)),
            (Some(w), Some(h)) if aiden_browser::ui_state::valid_browser_viewport(w, h)
        );
        let size_input = |key: &'static str,
                          label: &str,
                          edit: &rune::TextEdit,
                          access: fn(&mut H) -> &mut rune::TextEdit,
                          set: fn(&mut H, bool)| {
            aiden_ui::components::field::input_submitting::<H>(
                key,
                label,
                edit,
                access,
                "",
                (!valid, false),
                aiden_ui::components::field::Focus { focused: ui.settings_focus == Some(key), set },
                Some(|h: &mut H, _tx: &mut Tx| save_default_size(h)),
                &p,
                &t,
            )
            .grow(1.0)
            .min_w(0.0)
            .pl(7.0)
            .pr(4.0)
        };
        let width_field = size_input(
            "browser-default-width",
            "Default viewport width",
            &ui.default_width,
            |h: &mut H| &mut h.browser_ui_mut().default_width,
            focus_default_width::<H>,
        );
        let height_field = size_input(
            "browser-default-height",
            "Default viewport height",
            &ui.default_height,
            |h: &mut H| &mut h.browser_ui_mut().default_height,
            focus_default_height::<H>,
        );
        let current = defaults.viewport.clone();
        let rotate = Button::<H>::new("browser-default-rotate", "Rotate default viewport")
            .size(Size::Small)
            .variant(Variant::Transparent)
            .icon(&lucide::ROTATE_CW)
            .icon_only()
            .reduced(reduced)
            .on_press(move |h: &mut H, tx: &mut Tx| {
                let mut viewport = current.clone();
                std::mem::swap(&mut viewport.width, &mut viewport.height);
                h.on_browser_command(BrowserPanelCommand::SetDefaultViewport(viewport), tx);
            })
            .build(&p, &t);
        // `.browser-default-dimensions`: 58% of the row, gap 5.
        let dims = row()
            .key("browser-default-dimensions")
            .w_frac(0.58)
            .min_w(0.0)
            .items_center()
            .gap(5.0)
            .child(width_field)
            .child(text("×").font(t.small).color(p.text2))
            .child(height_field)
            .child(rotate);
        new_tabs = new_tabs.child(setting_row("Dimensions", dims, &p, &t));
    }
    let appearance_value = match defaults.appearance {
        aiden_browser::types::BrowserAppearance::System => "system",
        aiden_browser::types::BrowserAppearance::Light => "light",
        aiden_browser::types::BrowserAppearance::Dark => "dark",
    };
    new_tabs = new_tabs.child(setting_row(
        "Appearance",
        settings_select::<H>(
            ui,
            &mut popups,
            "browser-settings-appearance",
            "Appearance",
            192.0,
            appearance_value,
            vec![
                ("system".to_owned(), "System".to_owned()),
                ("light".to_owned(), "Light".to_owned()),
                ("dark".to_owned(), "Dark".to_owned()),
            ],
            |h: &mut H, v: &str, tx: &mut Tx| {
                use aiden_browser::types::BrowserAppearance;
                let appearance = match v {
                    "light" => BrowserAppearance::Light,
                    "dark" => BrowserAppearance::Dark,
                    _ => BrowserAppearance::System,
                };
                h.on_browser_command(BrowserPanelCommand::SetDefaultAppearance(appearance), tx);
            },
            &m,
            &p,
            &t,
        ),
        &p,
        &t,
    ));
    const ZOOMS: [f64; 17] =
        [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];
    new_tabs = new_tabs.child(setting_row(
        "Zoom",
        settings_select::<H>(
            ui,
            &mut popups,
            "browser-settings-zoom",
            "Zoom",
            192.0,
            &format!("{}", defaults.zoom),
            ZOOMS.iter().map(|z| (format!("{z}"), format!("{}%", (z * 100.0).round()))).collect(),
            |h: &mut H, v: &str, tx: &mut Tx| {
                if let Ok(zoom) = v.parse::<f64>() {
                    h.on_browser_command(BrowserPanelCommand::SetDefaultZoom(zoom), tx);
                }
            },
            &m,
            &p,
            &t,
        ),
        &p,
        &t,
    ));
    new_tabs = new_tabs.child(setting_row(
        "Recording frame rate",
        settings_select::<H>(
            ui,
            &mut popups,
            "browser-settings-fps",
            "Recording frame rate",
            192.0,
            &defaults.recording_fps.to_string(),
            [30u32, 60].iter().map(|f| (f.to_string(), format!("{f} fps"))).collect(),
            |h: &mut H, v: &str, tx: &mut Tx| {
                if let Ok(fps) = v.parse::<u32>() {
                    h.on_browser_command(BrowserPanelCommand::SetRecordingFps(fps), tx);
                }
            },
            &m,
            &p,
            &t,
        ),
        &p,
        &t,
    ));
    let link_value = match defaults.link_opening {
        BrowserLinkOpening::Ask => "ask",
        BrowserLinkOpening::Browser => "browser",
        BrowserLinkOpening::External => "external",
    };
    new_tabs = new_tabs.child(setting_row(
        "Open links in",
        settings_select::<H>(
            ui,
            &mut popups,
            "browser-settings-links",
            "Open links in",
            192.0,
            link_value,
            vec![
                ("ask".to_owned(), "Ask each time".to_owned()),
                ("browser".to_owned(), "Aiden browser".to_owned()),
                ("external".to_owned(), "System browser".to_owned()),
            ],
            |h: &mut H, v: &str, tx: &mut Tx| {
                let next = match v {
                    "browser" => BrowserLinkOpening::Browser,
                    "external" => BrowserLinkOpening::External,
                    _ => BrowserLinkOpening::Ask,
                };
                h.on_browser_command(BrowserPanelCommand::SetLinkOpening(next), tx);
            },
            &m,
            &p,
            &t,
        ),
        &p,
        &t,
    ));
    let agent_allowed_default = defaults.agent_access == BrowserAgentAccess::Allow;
    let override_value = match state.agent_access_override {
        BrowserAgentAccessOverride::Inherit => "inherit",
        BrowserAgentAccessOverride::Allow => "allow",
        BrowserAgentAccessOverride::Off => "off",
    };
    // Browser access is the user's call: Live may not grant it, here or in the portaled options.
    // The group is a `display: contents` wrapper in React, so it keeps the section's own row gap.
    let access_controls = col()
        .w_full()
        .gap(10.0)
        .data(BrowserLiveGuard("you"))
        .child(checkbox::<H>(
            "browser-settings-agent-default",
            "Allow Aiden to use browsers by default",
            agent_allowed_default,
            false,
            move |h: &mut H| {
                h.on_browser_command_sync(BrowserPanelCommand::SetDefaultAgentAccess(!agent_allowed_default));
            },
            &p,
            &t,
        ))
        .child(setting_row(
            "Access in this workspace",
            settings_select_guarded::<H>(
                ui,
                &mut popups,
                "browser-settings-ws-access",
                "Access in this workspace",
                192.0,
                override_value,
                vec![
                    ("inherit".to_owned(), "Use global default".to_owned()),
                    ("allow".to_owned(), "Allow".to_owned()),
                    ("off".to_owned(), "Off".to_owned()),
                ],
                Some("you"),
                |h: &mut H, v: &str, tx: &mut Tx| {
                    let next = match v {
                        "allow" => BrowserAgentAccessOverride::Allow,
                        "off" => BrowserAgentAccessOverride::Off,
                        _ => BrowserAgentAccessOverride::Inherit,
                    };
                    h.on_browser_command(BrowserPanelCommand::SetWorkspaceAgentAccess(next), tx);
                },
                &m,
                &p,
                &t,
            ),
            &p,
            &t,
        ));
    new_tabs = new_tabs.child(access_controls);
    new_tabs = new_tabs
        .child(
            text(format!(
                "Aiden browser access is {} in this workspace.",
                if state.agent_access_allowed { "allowed" } else { "off" }
            ))
            .font(t.small)
            .color(p.text2),
        )
        .child(checkbox::<H>(
            "browser-settings-auto-show",
            "Show the browser when Aiden uses it",
            defaults.auto_show,
            false,
            {
                let cur = defaults.auto_show;
                move |h: &mut H| {
                    h.on_browser_command_sync(BrowserPanelCommand::SetAutoShow(!cur));
                }
            },
            &p,
            &t,
        ));

    let managed = ui.managed_profile(state);
    let mut profiles = col()
        .w_full()
        .gap(10.0)
        .child(text("Profiles").font(t.strong).color(p.text))
        .child(
            text(
                "Each profile keeps its own cookies and website data. Incognito data is discarded when its tabs close.",
            )
            .font(t.small)
            .color(p.text2)
            .wrap(),
        )
        .child(setting_row(
            "Manage profile",
            settings_select::<H>(
                ui,
                &mut popups,
                "browser-settings-manage-profile",
                "Manage profile",
                192.0,
                managed.map_or("", |pr| pr.id.as_str()),
                state.profiles.iter().map(|item| (item.id.clone(), item.name.clone())).collect(),
                |h: &mut H, v: &str, _tx: &mut Tx| h.browser_ui_mut().manage_profile_id = Some(v.to_owned()),
                &m,
                &p,
                &t,
            ),
            &p,
            &t,
        ));
    if let Some(profile) = managed.filter(|pr| pr.id != "default" && pr.id != "incognito") {
        let name = ui.profile_name.text.trim();
        let name_field = aiden_ui::components::field::input_submitting::<H>(
            "browser-settings-profile-name",
            "Profile name",
            &ui.profile_name,
            |h: &mut H| &mut h.browser_ui_mut().profile_name,
            "",
            (false, false),
            aiden_ui::components::field::Focus {
                focused: ui.settings_focus == Some("browser-settings-profile-name"),
                set: focus_profile_name::<H>,
            },
            Some(|h: &mut H, tx: &mut Tx| rename_profile(h, tx)),
            &p,
            &t,
        )
        .grow(1.0)
        .min_w(0.0);
        let rename = Button::<H>::new("browser-settings-rename-profile", "Rename")
            .size(Size::Small)
            .disabled(busy || name.is_empty() || name == profile.name)
            .reduced(reduced)
            .on_press(|h: &mut H, tx: &mut Tx| rename_profile(h, tx))
            .build(&p, &t);
        let delete =
            Button::<H>::new(format!("browser-profile-del-{}", profile.id), format!("Delete {} profile", profile.name))
                .size(Size::Small)
                .icon(&lucide::TRASH_2)
                .icon_only()
                .disabled(busy)
                .reduced(reduced)
                .on_press(|h: &mut H, _tx: &mut Tx| h.browser_ui_mut().delete_profile_open = true)
                .build(&p, &t);
        profiles = profiles.child(
            row()
                .key("browser-profile-edit")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(7.0)
                .child(name_field)
                .child(rename)
                .child(delete),
        );
    }
    let new_name_field = aiden_ui::components::field::input_submitting::<H>(
        "browser-new-profile-input",
        "New profile name",
        &ui.new_profile_name,
        |h: &mut H| &mut h.browser_ui_mut().new_profile_name,
        "New profile name",
        (false, false),
        aiden_ui::components::field::Focus {
            focused: ui.settings_focus == Some("browser-new-profile-input"),
            set: focus_new_profile::<H>,
        },
        Some(|h: &mut H, tx: &mut Tx| add_profile(h, tx)),
        &p,
        &t,
    )
    .grow(1.0)
    .min_w(0.0);
    profiles = profiles.child(
        row().w_full().min_w(0.0).items_center().gap(7.0).child(new_name_field).child(
            Button::<H>::new("browser-add-profile-btn", "Add profile")
                .size(Size::Small)
                .icon(&lucide::PLUS)
                .disabled(busy || ui.new_profile_name.text.trim().is_empty())
                .reduced(reduced)
                .on_press(|h: &mut H, tx: &mut Tx| add_profile(h, tx))
                .build(&p, &t),
        ),
    );

    if let Some(profile) = managed.filter(|pr| pr.kind == aiden_browser::types::BrowserProfileKind::Persistent) {
        profiles =
            profiles.child(browser_import::<H>(ui, &mut popups, &profile.id, &profile.name, busy, reduced, &m, &p, &t));
    }

    body = body.child(new_tabs).child(profiles);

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
        &p,
        &t,
    );

    let frame = DialogFrame {
        key: BROWSER_SETTINGS_DIALOG_KEY,
        title: "Browser settings",
        description: Some("Browser preferences apply to new tabs opened by you or Aiden."),
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport,
    };
    let settings = dialog::<H>(
        frame,
        &dstate,
        // `.browser-settings` (`max-height: 65vh; overflow-y: auto`) scrolls in the dialog's own
        // body scroller, which `dialog` caps at the 85vh frame; a capped non-scrolling column
        // here would clip the profile rows out of reach instead of scrolling them.
        body,
        Some(footer),
        |h: &mut H, _| h.browser_ui_mut().settings_open = false,
        &m,
        &p,
        &t,
    );
    let alert = managed.filter(|_| ui.delete_profile_open);
    if popups.is_empty() && alert.is_none() {
        return Some(settings);
    }
    let mut root = rune::el().absolute(0.0, 0.0).size(viewport.0, viewport.1).child(settings);
    for popup in popups {
        root = root.child(popup);
    }
    if let Some(profile) = alert {
        root = root.child(delete_profile_alert::<H>(&profile.id, &profile.name, busy, viewport, &m, &p, &t));
    }
    Some(root)
}

/// `.browser-import` (`renderer/components/browser-settings.tsx`): Import browser cookies… lists
/// the profiles of other browsers (`import_sources`); choosing one and Import into … copies its
/// cookies into the managed persistent profile (`import_cookies`). Listing never reads cookie
/// values or credentials: only the Import button does, and on macOS it may ask for the Keychain.
#[allow(clippy::too_many_arguments, reason = "mirrors the React closure's captures")]
fn browser_import<H: BrowserHost>(
    ui: &crate::host::BrowserUiState,
    popups: &mut Vec<El>,
    profile_id: &str,
    profile_name: &str,
    busy: bool,
    reduced: bool,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let import = &ui.import;
    let mut block = col().key("browser-import").w_full().gap(8.0).child(
        row().child(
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
        ),
    );
    match import.sources.as_deref() {
        Some([]) => {
            block = block.child(text("No supported browser profiles found.").font(t.small).color(p.text2).wrap());
        }
        Some(sources) => {
            let selected = sources.iter().find(|s| s.id == import.source_id);
            let options = sources
                .iter()
                .map(|s| {
                    let running = if s.running { " (quit browser first)" } else { "" };
                    (s.id.clone(), format!("{} — {}{running}", s.browser, s.profile))
                })
                .collect();
            block = block.child(setting_row(
                "Import from",
                settings_select::<H>(
                    ui,
                    popups,
                    "browser-import-source",
                    "Source browser profile",
                    224.0,
                    &import.source_id,
                    options,
                    |h: &mut H, v: &str, _tx: &mut Tx| h.browser_ui_mut().import.source_id = v.to_owned(),
                    m,
                    p,
                    t,
                ),
                p,
                t,
            ));
            let keychain = if cfg!(target_os = "macos") { " macOS may ask for Keychain access." } else { "" };
            block = block.child(
                text(format!("Copy cookies into {profile_name}. Your source browser stays unchanged.{keychain}"))
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            );
            let running = selected.is_some_and(|s| s.running);
            if running {
                block = block.child(
                    text("Quit the source browser, then click Import browser cookies again to refresh its status.")
                        .font(t.small)
                        .color(p.text2)
                        .wrap(),
                );
            }
            let label = if busy { "Importing…".to_owned() } else { format!("Import into {profile_name}") };
            let (source_id, target) = (import.source_id.clone(), profile_id.to_owned());
            block = block.child(
                row().child(
                    Button::<H>::new("browser-import-cookies-btn", label)
                        .size(Size::Small)
                        .disabled(busy || import.source_id.is_empty() || running)
                        .reduced(reduced)
                        .on_press(move |h: &mut H, tx: &mut Tx| {
                            if h.browser_ui().settings_busy {
                                return;
                            }
                            h.browser_ui_mut().settings_busy = true;
                            h.on_browser_command(
                                BrowserPanelCommand::ImportCookies {
                                    source_id: source_id.clone(),
                                    profile_id: target.clone(),
                                },
                                tx,
                            );
                        })
                        .build(p, t),
                ),
            );
        }
        None => {}
    }
    if !import.message.is_empty() {
        block = block.child(
            text(import.message.clone())
                .key("browser-import-status")
                .role("status")
                .font(t.small)
                .color(p.text2)
                .wrap(),
        );
    }
    block
}

/// The profile delete confirmation (`AlertDialog`, `keepOpenOnConfirm`): Cancel closes it; Delete
/// profile runs `profile_delete`, then closes it, and on success manages the default profile.
fn delete_profile_alert<H: BrowserHost>(
    profile_id: &str,
    name: &str,
    busy: bool,
    viewport: (f32, f32),
    m: &Motion,
    p: &Pal,
    t: &Type,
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
                let ui = h.browser_ui_mut();
                ui.settings_busy = false;
                ui.delete_profile_open = false;
                if ui.error.is_none() {
                    ui.manage_profile_id = Some("default".to_owned());
                }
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

/// Duration of the settings section scroll glide (`--motion-large-duration`, `GLIDE_MS = 360`).
pub const LINKS_SCROLL_GLIDE_MS: f64 = 360.0;

/// Settings anchor request (`SettingsAnchorContext` value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsAnchor {
    /// Target section id (`"links"`).
    pub section: String,
    /// Monotonic request counter so repeating the same section scrolls again.
    pub request: u64,
}

#[derive(Debug, Clone, Copy)]
struct ActiveGlide {
    from: f64,
    to: f64,
    start_ms: Option<f64>,
    written: f64,
}

/// State controller for `LinksSettings` section anchoring + quartic ease-out scroll glide
/// (`renderer/lib/scroll-into-view.ts` `glideIntoView`).
#[derive(Debug, Default, Clone)]
pub struct LinksAnchorController {
    last_request: Option<u64>,
    active: Option<ActiveGlide>,
    scroll_invocations: usize,
}

impl LinksAnchorController {
    /// Number of instant `scrollIntoView` measurements/jumps performed so far.
    pub fn scroll_invocations(&self) -> usize {
        self.scroll_invocations
    }

    /// Whether a frame-by-frame glide is currently pending.
    pub fn is_gliding(&self) -> bool {
        self.active.is_some()
    }

    /// Reconciles `anchor` against the current `scroll_top`, target centered `middle`, and
    /// `reduce_motion` preference. Returns the new `scroll_top`.
    pub fn sync(&mut self, anchor: Option<&SettingsAnchor>, scroll_top: f64, middle: f64, reduce_motion: bool) -> f64 {
        let req = anchor.filter(|a| a.section == "links").map(|a| a.request);
        if req == self.last_request {
            return scroll_top;
        }
        self.last_request = req;
        // Leaving the links spot stops any in-flight glide right where it is.
        self.active = None;
        let Some(_req) = req else {
            return scroll_top;
        };
        self.scroll_invocations += 1;
        if reduce_motion {
            return middle;
        }
        if (middle - scroll_top).abs() < f64::EPSILON {
            return scroll_top;
        }
        self.active = Some(ActiveGlide { from: scroll_top, to: middle, start_ms: None, written: scroll_top });
        scroll_top
    }

    /// Advances one animation frame at `now_ms`, returning the updated `scroll_top`.
    pub fn advance(&mut self, now_ms: f64, current_scroll_top: f64) -> f64 {
        let Some(mut glide) = self.active else {
            return current_scroll_top;
        };
        if (current_scroll_top - glide.written).abs() > 1.0 {
            self.active = None;
            return current_scroll_top;
        }
        let start = *glide.start_ms.get_or_insert(now_ms);
        let progress = ((now_ms - start) / LINKS_SCROLL_GLIDE_MS).clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - progress).powi(4);
        let next = glide.from + (glide.to - glide.from) * eased;
        glide.written = next;
        self.active = (progress < 1.0).then_some(glide);
        next
    }
}

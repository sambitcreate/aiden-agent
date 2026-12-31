//! `LinksSettings` (`renderer/components/settings/links-settings.tsx`) and `BrowserSettings`
//! (`renderer/components/browser-settings.tsx`).

use std::rc::Rc;

use aiden_browser::link_routing::BrowserLinkOpening;
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::Motion;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::settings::{Chrome, FieldLayout, field};
use aiden_ui::{Pal, Type};
use rune::{Align, El, Tx, col, row, text};

use crate::host::BrowserHost;

mod dialog;

pub use dialog::browser_settings_dialog;
pub(crate) use dialog::size_value;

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
/// selected one. `onValueChange` fires only for a different value, as Radix does. The caller
/// mounts `popups` at its root.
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
            .on_press(move |h: &mut H, tx: &mut Tx| {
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

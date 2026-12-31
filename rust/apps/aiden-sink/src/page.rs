//! The interactive sink page (`ComponentSink`): every story on one scrolling page under a toolbar
//! for the theme preset, light/dark, contrast, reduce motion, UI font size and the "Worst case"
//! stress data. `aiden-sink --page` opens it; nothing in the packaged app can reach it.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::config::{AppearanceMode, PresetId, ReduceMotionPref, preset_variant};
use aiden_theme::generated::{PRESETS, RADII};
use aiden_theme::{AppearanceConfig, AppliedAppearance, Scheme, SystemAppearance, apply};
use aiden_ui::components::button::{Button, Size, Variant as ButtonVariant};
use aiden_ui::components::controls::{self, Choice};
use aiden_ui::components::field::{self, SelectSize};
use aiden_ui::components::marks;
use aiden_ui::components::overlay::{self, MenuEntry, MenuHandlers, MenuItem};
use aiden_ui::components::text::{self, Ink, Step};
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El, Tx, col, el, row};

use crate::stories::{self, STORIES, SinkState, Story};
use crate::variant::Variant;

/// The stress data of the React sink (`WORST`).
pub(crate) struct Worst {
    pub long_name: &'static str,
    pub long_model: &'static str,
    pub long_path: &'static str,
    pub long_filter: &'static str,
    pub multilingual: &'static str,
    pub huge_count: &'static str,
    pub huge_cost: &'static str,
    pub huge_usage: &'static str,
}

pub(crate) const WORST: Worst = Worst {
    long_name: "plugin:northwind-enterprise-monorepo-compliance-reviewer-v2-extended",
    long_model: "openrouter/anthropic/claude-opus-4-1-20250805:extended-thinking",
    long_path: "/Users/aleksandra-wisniewska/Documents/client-work/northwind-enterprise-monorepo/packages/billing-reconciliation-v2",
    long_filter: "Filter plugin:northwind-enterprise-monorepo-compliance-reviewer-v2-extended",
    multilingual: "👩🏽‍💻 Priya — Daily Ops & Escalation Triage · 東京/العربية · José Muñoz III",
    huge_count: "1,284,910",
    huge_cost: "$4,829.50",
    huge_usage: "1,284,910 tokens · $4,829.50",
};

/// An overlay a story's trigger opens on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageOverlay {
    Dialog,
    BusyDialog,
    BlockedDialog,
    Alert,
    Menu,
    Popover,
    Anchored,
    Command,
    /// The toolbar's preset menu and UI font size list.
    Preset,
    FontSize,
}

/// The page's own state.
#[derive(Clone, Debug)]
pub struct PageState {
    /// The appearance the toolbar builds on; the sink never changes it.
    pub base: AppearanceConfig,
    /// What the toolbar applied (`None` while a story is mounted alone).
    pub applied: Option<AppliedAppearance>,
    pub preset: PresetId,
    pub scheme: Scheme,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    pub ui_font_size: u8,
    /// `data-sink-mode="worst"`.
    pub worst: bool,
    pub overlay: Option<PageOverlay>,
    pub highlighted: Option<usize>,
    pub pinned: bool,
    pub by_name: bool,
}

impl Default for PageState {
    fn default() -> Self {
        Self {
            base: AppearanceConfig::default(),
            applied: None,
            preset: PresetId::Aiden,
            scheme: Scheme::Light,
            high_contrast: false,
            reduce_motion: false,
            ui_font_size: 14,
            worst: false,
            overlay: None,
            highlighted: None,
            pinned: true,
            by_name: false,
        }
    }
}

impl PageState {
    /// The demo words, or the stress data while Worst case is on.
    pub(crate) fn pick<'a>(&self, demo: &'a str, worst: &'a str) -> &'a str {
        if self.worst { worst } else { demo }
    }

    pub(crate) fn open(&mut self, overlay: PageOverlay) {
        self.highlighted = None;
        self.overlay = Some(overlay);
    }

    pub(crate) fn close(&mut self) {
        self.overlay = None;
    }

    pub(crate) fn shows(&self, overlay: PageOverlay) -> bool {
        self.overlay == Some(overlay)
    }
}

/// The sections, in page order, each with its stories.
const SECTIONS: [(&str, &[&str]); 8] = [
    ("Buttons", &["button-variants", "button-sizes"]),
    ("Text", &["text"]),
    ("Inputs", &["input", "textarea", "select", "list-search"]),
    ("Choices", &["switch", "checkbox", "radio", "radio-choice-card", "segmented-tabs", "slider-progress"]),
    (
        "Status",
        &["badge", "badge-compact", "status", "callout", "composer-banners", "empty-state-stat", "marks", "error-view"],
    ),
    (
        "Overlays",
        &["tooltip-hint-hovercard", "popover", "popover-anchor", "dropdown-menu", "context-menu", "dialog", "toasts"],
    ),
    ("Lists", &["sidebar-rows", "datatable-disclosure", "command-list"]),
    ("Settings", &["settings-page"]),
];

/// The shared primitives each story shows, as `module::name` in `aiden_ui::components` (`covers`).
pub const COVERS: &[(&str, &[&str])] = &[
    ("button-variants", &["button::Button"]),
    ("button-sizes", &["button::action_group"]),
    ("input", &["field::input", "text::label"]),
    ("textarea", &["field::textarea"]),
    ("select", &["field::select_trigger"]),
    ("list-search", &["field::ListSearch"]),
    ("switch", &["controls::switch"]),
    ("checkbox", &["controls::checkbox"]),
    ("radio", &["controls::radio_dot"]),
    ("radio-choice-card", &["controls::radio_cards", "controls::radio_cards_with_disabled"]),
    ("segmented-tabs", &["controls::segmented", "controls::tabs"]),
    ("slider-progress", &["controls::slider", "controls::progress"]),
    ("badge", &["text::badge"]),
    ("status", &["text::status"]),
    ("callout", &["text::callout"]),
    ("composer-banners", &["banner_stack::ComposerBanner", "banner_stack::banner_notice_text"]),
    ("empty-state-stat", &["text::empty_state", "data::stat"]),
    ("marks", &["marks::memory_card_icon"]),
    ("error-view", &["text::error_view"]),
    ("text", &["text::styled", "text::kbd", "text::separator", "marks::aiden_icon"]),
    (
        "tooltip-hint-hovercard",
        &["overlay::tooltip", "overlay::info_hint_trigger", "overlay::info_hint_content", "overlay::hover_card"],
    ),
    ("popover", &["overlay::popover"]),
    ("dropdown-menu", &["overlay::menu", "overlay::menu_trigger"]),
    ("dialog", &["overlay::dialog", "overlay::dialog_submitting", "overlay::alert_dialog", "overlay::dialog_footer"]),
    ("toasts", &["toast_view::toaster"]),
    ("sidebar-rows", &["shell::sidebar_list_group", "shell::sidebar_list_item", "shell::SplitView"]),
    ("datatable-disclosure", &["data::data_table", "data::disclosure"]),
    ("command-list", &["command::command_input", "command::command_list"]),
    (
        "settings-page",
        &[
            "settings::field_set",
            "settings::field_set_with",
            "settings::field",
            "settings::field_with",
            "settings::field_row_button",
            "settings::settings_disclosure",
            "settings_subpage::SettingsSubpage",
            "text::heading",
            "text::glyph",
        ],
    ),
];

/// The stories the page shows, in order.
pub fn page_stories() -> impl Iterator<Item = &'static Story> {
    SECTIONS.iter().flat_map(|(_, keys)| keys.iter()).filter_map(|key| STORIES.iter().find(|s| s.key == *key))
}

impl SinkState {
    /// The page, starting from the app's saved appearance.
    pub fn page(base: AppearanceConfig, system_dark: bool) -> Self {
        let scheme = aiden_theme::apply::effective_scheme(base.mode, system_dark);
        let mut s = Self::new(0, Variant::DEFAULT);
        s.page = PageState {
            preset: match base.variant(scheme).preset {
                aiden_theme::config::ThemeSelection::Preset(preset) => preset,
                aiden_theme::config::ThemeSelection::Custom => PresetId::Aiden,
            },
            scheme,
            reduce_motion: base.reduce_motion == ReduceMotionPref::On,
            ui_font_size: base.ui_font_size as u8,
            base,
            ..PageState::default()
        };
        s.apply_toolbar();
        s
    }

    /// Applies the toolbar's choices the way the app applies its settings
    /// (`applySinkAppearance`). The base appearance stays as it was read.
    pub(crate) fn apply_toolbar(&mut self) {
        let page = &self.page;
        let mut config = AppearanceConfig {
            mode: match page.scheme {
                Scheme::Light => AppearanceMode::Light,
                Scheme::Dark => AppearanceMode::Dark,
            },
            reduce_motion: if page.reduce_motion { ReduceMotionPref::On } else { ReduceMotionPref::Off },
            ui_font_size: f64::from(page.ui_font_size),
            ..page.base.clone()
        };
        let mut variant = preset_variant(page.preset, page.scheme);
        if page.high_contrast {
            variant.contrast = 100.0;
        }
        *config.variant_mut(page.scheme) = variant;
        let system = SystemAppearance {
            dark: page.scheme == Scheme::Dark,
            high_contrast: page.high_contrast,
            reduced_motion: false,
        };
        let applied = apply(&config, system);
        self.pal = Pal::new(&applied);
        self.ty = Type::of(&applied);
        self.page.applied = Some(applied);
    }
}

const PRESET_KEY: &str = "sink-preset";
const FONT_SIZE_KEY: &str = "sink-font-size";
const UI_FONT_SIZES: [u8; 4] = [12, 14, 16, 18];

fn toggle(key: &str, label: &str, glyph: &'static rune::Icon, on: bool) -> Button<SinkState> {
    Button::new(key, label).variant(ButtonVariant::Bar).size(Size::Small).icon(glyph).pressed(on)
}

fn toolbar(s: &SinkState, m: &Motion, p: &Pal, t: &Type) -> El {
    let page = &s.page;
    let label = page.preset.preset().label;
    let data = controls::segmented(
        "sink-data",
        "Fixture data",
        &[Choice::new("demo", "Demo data"), Choice::new("worst", "Worst case")],
        if page.worst { "worst" } else { "demo" },
        |s: &mut SinkState, value: &str| s.page.worst = value == "worst",
        p,
        t,
    );
    let scheme = controls::segmented(
        "sink-scheme",
        "Scheme",
        &[Choice::new("light", "Light"), Choice::new("dark", "Dark")],
        page.scheme.as_str(),
        |s: &mut SinkState, value: &str| {
            s.page.scheme = if value == "dark" { Scheme::Dark } else { Scheme::Light };
            s.apply_toolbar();
        },
        p,
        t,
    );
    let preset = overlay::menu_trigger(
        Button::<SinkState>::new(PRESET_KEY, label)
            .size(Size::Small)
            .icon(&lucide::PALETTE)
            .aria_label(format!("Theme preset: {label}"))
            .on_press(|s: &mut SinkState, _| s.page.open(PageOverlay::Preset))
            .build(p, t),
        page.shows(PageOverlay::Preset),
    );
    let font_size = field::select_trigger(
        FONT_SIZE_KEY,
        "UI font size",
        &format!("{}px", page.ui_font_size),
        page.shows(PageOverlay::FontSize),
        (SelectSize::Small, false),
        |s: &mut SinkState| s.page.open(PageOverlay::FontSize),
        p,
        t,
    )
    .w(80.0);
    let contrast = toggle("sink-contrast", "Contrast", &lucide::CONTRAST, page.high_contrast)
        .on_press(|s: &mut SinkState, _| {
            s.page.high_contrast = !s.page.high_contrast;
            s.apply_toolbar();
        })
        .build(p, t);
    let reduce = toggle("sink-reduce-motion", "Reduce motion", &lucide::SPARKLES, page.reduce_motion)
        .on_press(|s: &mut SinkState, _| {
            s.page.reduce_motion = !s.page.reduce_motion;
            s.apply_toolbar();
        })
        .build(p, t);
    let mut bar = row()
        .key("sink-toolbar")
        .role("banner")
        .w_full()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .px(24.0)
        .py(12.0)
        .fill(p.background)
        .child(marks::aiden_icon(16.0, p))
        .child(text::styled("Component sink", Step::Strong, Ink::Primary, p, t))
        .child(text::styled("Development only", Step::Mini, Ink::Tertiary, p, t))
        .child(el().grow(1.0))
        .children([data, preset, scheme, font_size, contrast, reduce]);
    let handlers = |select: fn(&mut SinkState, &str)| MenuHandlers {
        select: Rc::new(move |s: &mut SinkState, id: &str, _: &mut Tx| {
            select(s, id);
            s.page.close();
            s.apply_toolbar();
        }),
        highlight: Rc::new(|s: &mut SinkState, row| s.page.highlighted = row),
        dismiss: Box::new(|s: &mut SinkState, _: &mut Tx| s.page.close()),
    };
    if page.shows(PageOverlay::Preset) {
        let mut entries = vec![MenuEntry::Label("Theme preset".into())];
        entries.extend(PRESETS.iter().map(|preset| MenuEntry::Radio {
            item: MenuItem::new(preset.id.as_str(), preset.label),
            checked: preset.id == page.preset,
        }));
        let pick = |s: &mut SinkState, id: &str| s.page.preset = PresetId::parse(id).unwrap_or(s.page.preset);
        bar = bar.child(overlay::menu(
            "sink-preset-menu",
            PRESET_KEY,
            &entries,
            page.highlighted,
            handlers(pick),
            m,
            p,
            t,
        ));
    }
    if page.shows(PageOverlay::FontSize) {
        let entries: Vec<MenuEntry> = UI_FONT_SIZES
            .iter()
            .map(|size| MenuEntry::Radio {
                item: MenuItem::new(&size.to_string(), &format!("{size}px")),
                checked: *size == page.ui_font_size,
            })
            .collect();
        let pick = |s: &mut SinkState, id: &str| s.page.ui_font_size = id.parse().unwrap_or(s.page.ui_font_size);
        bar = bar.child(overlay::menu(
            "sink-font-size-menu",
            FONT_SIZE_KEY,
            &entries,
            page.highlighted,
            handlers(pick),
            m,
            p,
            t,
        ));
    }
    bar
}

fn case(s: &SinkState, story: &Story, p: &Pal, t: &Type) -> El {
    let mut body = (story.build)(s, p, t).key(format!("sink-body-{}", story.key));
    if story.key == "settings-page" && s.page.worst {
        body = body.max_w(360.0);
    }
    col()
        .key(format!("sink-case-{}", story.key))
        .role("group")
        .label(story.title)
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .padding(16.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(text::styled(story.title, Step::SmallStrong, Ink::Secondary, p, t))
        .child(body)
}

/// The page: the toolbar, the sections, the toasts and whichever overlay is open.
pub fn page_view(s: &SinkState, cx: &mut Cx<SinkState>) -> El {
    let (p, t) = (&s.pal, &s.ty);
    let m = Motion::new(s.reduced_motion());
    let viewport = cx.window_layout("sink-page").map_or((1200.0, 900.0), |r| (r[2], r[3]));
    let mut main = col().w_full().max_w(1152.0).gap(40.0).px(24.0).py(32.0);
    for (title, keys) in SECTIONS {
        let cases = keys.iter().filter_map(|key| STORIES.iter().find(|story| story.key == *key));
        main = main.child(
            col()
                .key(format!("sink-section-{title}"))
                .role("region")
                .label(title)
                .w_full()
                .gap(16.0)
                .child(text::heading(title, 2, Step::Heading2, p, t))
                .children(cases.map(|story| case(s, story, p, t)).collect::<Vec<_>>()),
        );
    }
    let mut page = col()
        .key("sink-page")
        .w_full()
        .h_full()
        .fill(p.background)
        .child(toolbar(s, &m, p, t))
        .child(
            col()
                .key("sink-scroll")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .items_center()
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .child(main),
        )
        .child(stories::toast_overlay(s, p, t, viewport));
    page = match s.page.overlay {
        Some(PageOverlay::Dialog | PageOverlay::BusyDialog | PageOverlay::BlockedDialog) => {
            page.child(stories::dialog_overlay(s, p, t, viewport))
        }
        Some(PageOverlay::Alert) => page.child(stories::alert_overlay(s, p, t, viewport)),
        Some(PageOverlay::Menu) => page.child(stories::menu_overlay(s, p, t, viewport)),
        Some(PageOverlay::Popover) => page.child(stories::popover_overlay(s, p, t, viewport)),
        Some(PageOverlay::Command) => page.child(stories::command_overlay(s, p, t, viewport)),
        Some(PageOverlay::Anchored) => {
            let words = "Popover content placed at the anchor, not the button.";
            let body = col().w(232.0).child(text::styled(words, Step::Small, Ink::Primary, p, t).wrap());
            let close = |s: &mut SinkState, _: &mut Tx| s.page.close();
            page.child(overlay::popover("sink-anchored", "anchor", body, 12.0, close, &m, p))
        }
        Some(PageOverlay::Preset | PageOverlay::FontSize) | None => page,
    };
    page
}

/// Opens the page in a window.
pub fn run() {
    let init = || SinkState::page(AppearanceConfig::default(), false);
    rune::App::new(rune::AppSpec::new("Component sink", (1200.0, 900.0), init, page_view)).run();
}

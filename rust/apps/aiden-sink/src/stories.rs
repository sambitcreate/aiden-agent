//! The v0.1 stories. Each mirrors one `SinkCase` of `renderer/component-sink/component-sink.tsx`
//! in its demo-data state (same title, controls and accessible names), drawn inside the same case
//! card (`rounded-card bg-well p-4`, title small-strong secondary, content gap 12).

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::banner_stack::{
    BannerGroup, BannerNoticeDetailsUi, BannerSlot, BannerStack, BannerSurface, BannerTone, ComposerBanner,
    banner_notice_text,
};
use aiden_ui::components::button::{BUTTON_CORNER, Button, Size, Variant as ButtonVariant, control_shadows};
use aiden_ui::components::command::{self, CommandHandlers, CommandItem, CommandState};
use aiden_ui::components::controls::{self, Choice, ChoiceCard};
use aiden_ui::components::data::{self, Column};
use aiden_ui::components::field::{self, Density, Focus, ListSearch, SelectSize};
use aiden_ui::components::marks;
use aiden_ui::components::overlay::{
    self, AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers,
    MenuItem, MenuTone,
};
use aiden_ui::components::settings::{self, Chrome, FieldLayout};
use aiden_ui::components::shell::{self, SidebarLimits, SplitView};
use aiden_ui::components::text::{self, BadgeColor, Ink, Step};
use aiden_ui::components::toast_view;
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use aiden_ui::toast::{ToastAction, ToastKind, ToastSpec, ToastStack};
use aiden_ui::{Motion, Pal, Type};
use rune::{Cx, El, TextEdit, Tx, col, el, row};

use crate::page::{PageOverlay, PageState, WORST};
use crate::variant::Variant;

/// The case card's width in points; the reference shots pin the React case to the same width.
pub const CASE_WIDTH: f32 = 560.0;
/// Page padding around the case.
pub const PAGE_PADDING: f32 = 16.0;

type Build = fn(&SinkState, &Pal, &Type) -> El;
type Overlay = fn(&SinkState, &Pal, &Type, (f32, f32)) -> El;

/// One story.
#[derive(Clone, Copy)]
pub struct Story {
    /// The story key: reference folder and `--story` value.
    pub key: &'static str,
    /// The React `SinkCase` title (the reference shots find the case by it).
    pub title: &'static str,
    /// The case body.
    pub build: Build,
    /// An open overlay drawn over the page (rune-only stories).
    pub overlay: Option<Overlay>,
    /// Viewport height in points.
    pub height: f32,
    /// Shows a state the React sink reaches only by interaction: no React reference.
    pub rune_only: bool,
}

impl std::fmt::Debug for Story {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Story")
            .field("key", &self.key)
            .field("title", &self.title)
            .field("rune_only", &self.rune_only)
            .finish()
    }
}

const fn case(key: &'static str, title: &'static str, height: f32, build: Build) -> Story {
    Story { key, title, build, overlay: None, height, rune_only: false }
}

const fn open(key: &'static str, title: &'static str, height: f32, build: Build, overlay: Overlay) -> Story {
    Story { key, title, build, overlay: Some(overlay), height, rune_only: true }
}

/// Every v0.1 story, in sink order.
pub static STORIES: &[Story] = &[
    case("button-variants", "Variants: rest, disabled, loading", 460.0, button_variants),
    case("button-sizes", "Sizes, icon-only, link, joined squircle group", 180.0, button_sizes),
    case("input", "Input: empty, filled, disabled, invalid", 260.0, inputs),
    case("textarea", "Textarea: empty, filled, compact, disabled, invalid", 460.0, textareas),
    case("select", "Select: default, small, disabled", 200.0, selects),
    case("list-search", "ListSearchField: compact & fullWidth clearable", 160.0, list_search),
    case("switch", "Switch: off, on, disabled", 120.0, switches),
    case("checkbox", "Checkbox: off, on, disabled", 120.0, checkboxes),
    case("radio", "Radio: vertical, disabled item", 180.0, radios),
    case("radio-choice-card", "RadioChoiceCard: borderless selection cards", 320.0, radio_choice_cards),
    case("segmented-tabs", "Segmented, Tabs", 160.0, segmented_tabs),
    case("slider-progress", "Slider, Progress", 240.0, slider_progress),
    case("badge", "Badge: every color, with and without icon", 160.0, badges),
    case("badge-compact", "Badge: compact size", 120.0, badges_compact),
    case("status", "Status: default, error", 120.0, statuses),
    case("callout", "Callout: neutral and status fills", 460.0, callouts),
    case(
        "composer-banners",
        "ComposerBannerStack: attached seam-joined & detached priority groups",
        320.0,
        composer_banners,
    ),
    case("empty-state-stat", "EmptyState, Stat", 300.0, empty_state_stat),
    case("marks", "AidenActivityMark, ProviderIcon, MemoryCardIcon & broken-image fallback", 180.0, marks_case),
    case("error-view", "ErrorBoundaryView (full-window crash screen, clipped)", 320.0, error_view),
    case("text", "Text ladder, colors, metadata, keys, separator, icon", 480.0, text_ladder),
    case("popover-anchor", "Popover at an anchor", 120.0, popover_anchor),
    case("tooltip-hint-hovercard", "Tooltip, InfoHint, HoverCard", 120.0, tooltip_hint_hovercard),
    case("popover", "Popover", 120.0, popover_case),
    case("dropdown-menu", "Dropdown menu: items, disabled, destructive, check, radio, submenu", 120.0, dropdown_case),
    case("context-menu", "Context menu", 160.0, context_menu_case),
    case("dialog", "Dialog: plain, busy, confirm off; destructive alert", 120.0, dialog_case),
    case("toasts", "Toasts", 120.0, toasts_case),
    case("sidebar-rows", "Sidebar rows: rest, selected, trailing", 260.0, sidebar_rows),
    case("datatable-disclosure", "DataTable, Disclosure", 260.0, datatable_disclosure),
    case("command-list", "Command list in a popover, as the pickers use it", 120.0, command_case),
    case("settings-page", "Settings page", 1420.0, settings_page),
    open("dialog-open", "Dialog: plain, busy, confirm off; destructive alert", 600.0, dialog_case, dialog_overlay),
    open("alert-open", "Dialog: plain, busy, confirm off; destructive alert", 600.0, dialog_case, alert_overlay),
    open(
        "menu-open",
        "Dropdown menu: items, disabled, destructive, check, radio, submenu",
        420.0,
        dropdown_case,
        menu_overlay,
    ),
    open("popover-open", "Popover", 320.0, popover_case, popover_overlay),
    open("command-open", "Command list in a popover, as the pickers use it", 460.0, command_case, command_overlay),
    open("tooltip-open", "Tooltip, InfoHint, HoverCard", 240.0, tooltip_hint_hovercard, tooltip_overlay),
    open("info-hint-open", "Tooltip, InfoHint, HoverCard", 240.0, tooltip_hint_hovercard, info_hint_overlay),
    open("hover-card-open", "Tooltip, InfoHint, HoverCard", 280.0, tooltip_hint_hovercard, hover_card_overlay),
    open("toast-stack", "Toasts", 420.0, toasts_case, toast_overlay),
    open("split-view", "Sidebar rows: rest, selected, trailing", 480.0, sidebar_rows, split_view_overlay),
];

/// The story index for `key`.
pub fn story(key: &str) -> Option<usize> {
    STORIES.iter().position(|s| s.key == key)
}

/// The viewport of story `index`.
pub fn story_viewport(index: usize) -> (f32, f32) {
    match STORIES.get(index) {
        // The split view needs a window wider than the compact breakpoint.
        Some(s) if s.key == "split-view" => (960.0, s.height),
        Some(s) => (CASE_WIDTH + 2.0 * PAGE_PADDING, s.height),
        None => (CASE_WIDTH + 2.0 * PAGE_PADDING, 400.0),
    }
}

/// The sink's state: the story, its variant and every control's value.
pub struct SinkState {
    pub story: usize,
    pub variant: Variant,
    pub pal: Pal,
    pub ty: Type,
    pub focused: Option<&'static str>,
    pub input_empty: TextEdit,
    pub input_filled: TextEdit,
    pub input_disabled: TextEdit,
    pub input_invalid: TextEdit,
    pub textareas: [TextEdit; 5],
    pub query: TextEdit,
    pub popover_field: TextEdit,
    pub chat_name: TextEdit,
    pub settings_text: TextEdit,
    pub settings_notes: TextEdit,
    pub command: CommandState,
    pub select: String,
    pub checked: bool,
    pub segment: String,
    pub tab: String,
    pub choice_card: String,
    pub slider: f64,
    pub disclosure_open: bool,
    pub banner_details: BannerNoticeDetailsUi,
    pub folds: [bool; 2],
    pub toasts: ToastStack,
    pub split: SplitView,
    /// The open layers (the split view's compact sheet joins them).
    pub layers: aiden_ui::layers::LayerStack,
    /// The interactive page's own state (`crate::page`); stories leave it at rest.
    pub page: PageState,
}

impl SinkState {
    /// The demo-data state of story `story` under `variant`.
    pub fn new(story: usize, variant: Variant) -> Self {
        let (pal, ty) = variant.kit();
        let mut toasts = ToastStack::new();
        if STORIES.get(story).is_some_and(|s| s.key == "toast-stack") {
            for (kind, title, action) in [
                (ToastKind::Normal, "Copied to clipboard", None),
                (ToastKind::Success, "Saved", None),
                (ToastKind::Error, "Couldn't save", None),
                (ToastKind::Normal, "Marked done", Some(ToastAction { label: "Undo".into(), id: "undo".into() })),
            ] {
                let spec = ToastSpec { kind, title: title.into(), action, ..ToastSpec::default() };
                toasts.push(spec, 52.0, 0.0);
            }
        }
        Self {
            story,
            variant,
            pal,
            ty,
            focused: None,
            input_empty: TextEdit::new(""),
            input_filled: TextEdit::new("Weekly report"),
            input_disabled: TextEdit::new("Read only"),
            input_invalid: TextEdit::new("not a url"),
            textareas: [
                TextEdit::new(""),
                TextEdit::new("Line one\nLine two"),
                TextEdit::new(""),
                TextEdit::new("Read only"),
                TextEdit::new("Too long"),
            ],
            query: TextEdit::new(""),
            popover_field: TextEdit::new(""),
            chat_name: TextEdit::new("Weekly report"),
            settings_text: TextEdit::new(""),
            settings_notes: TextEdit::new(""),
            command: CommandState::new(),
            select: "balanced".into(),
            checked: true,
            segment: "all".into(),
            tab: "general".into(),
            choice_card: "ask".into(),
            slider: 40.0,
            disclosure_open: false,
            banner_details: BannerNoticeDetailsUi::default(),
            folds: [false, true],
            toasts,
            // The React fallback limits (no `sidebarSize`) in the 960 pt window the story opens.
            layers: aiden_ui::layers::LayerStack::new(),
            page: PageState::default(),
            split: SplitView::with_limits(SidebarLimits::COMPONENT_DEFAULT, false, f32::NAN, 960.0),
        }
    }
}

impl SinkState {
    fn banner_details(&mut self) -> &mut BannerNoticeDetailsUi {
        &mut self.banner_details
    }

    /// Whether motion is reduced: the toolbar's choice on the page, else the variant's.
    pub(crate) fn reduced_motion(&self) -> bool {
        self.page.applied.as_ref().map_or_else(|| self.variant.applied().reduce_motion, |applied| applied.reduce_motion)
    }
}

/// The sink view: the page base, the case card, and the story's open overlay.
pub fn view(s: &SinkState, _cx: &mut Cx<SinkState>) -> El {
    let Some(story) = STORIES.get(s.story) else {
        return el().fill(s.pal.window_base);
    };
    let (p, t) = (&s.pal, &s.ty);
    let viewport = story_viewport(s.story);
    let card = col()
        .key("case")
        .w(CASE_WIDTH)
        .gap(12.0)
        .padding(16.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(text::styled(story.title, Step::SmallStrong, Ink::Secondary, p, t).key("case-title").wrap())
        .child((story.build)(s, p, t).key("case-body"));
    let mut page = col()
        .key("sink")
        .size(viewport.0, viewport.1)
        .fill(p.window_base)
        .padding(PAGE_PADDING)
        .items_start()
        .child(card);
    if let Some(overlay) = story.overlay {
        page = page.child(overlay(s, p, t, viewport));
    }
    page
}

// ---- helpers ----

/// Opens `overlay` on the interactive page.
fn opens(overlay: PageOverlay) -> impl Fn(&mut SinkState, &mut Tx) + 'static {
    move |s, _| s.page.open(overlay)
}

fn wrap(children: Vec<El>) -> El {
    row().w_full().flex_wrap().items_center().gap(12.0).children(children)
}

fn stack(gap: f32, children: Vec<El>) -> El {
    col().w_full().gap(gap).children(children)
}

fn no_focus() -> Focus<SinkState> {
    Focus { focused: false, set: |_, _| {} }
}

fn dim(e: El) -> El {
    e.opacity(DISABLED_OPACITY).disabled(true)
}

fn vertical_separator(p: &Pal) -> El {
    el().role("separator").w(1.0).h(16.0).fill(p.separator)
}

/// `InlineMetadata`: mini, tertiary.
fn inline_metadata(s: &str, p: &Pal, t: &Type) -> El {
    text::styled(s, Step::Mini, Ink::Tertiary, p, t)
}

fn btn(key: &str, label: &str) -> Button<SinkState> {
    Button::new(key, label)
}

// ---- buttons ----

const BUTTON_VARIANTS: [(&str, ButtonVariant); 9] = [
    ("filled", ButtonVariant::Filled),
    ("muted", ButtonVariant::Muted),
    ("transparent", ButtonVariant::Transparent),
    ("glass", ButtonVariant::Glass),
    ("toolbar", ButtonVariant::Toolbar),
    ("bar", ButtonVariant::Bar),
    ("glassAccent", ButtonVariant::GlassAccent),
    ("accent", ButtonVariant::Accent),
    ("destructive", ButtonVariant::Destructive),
];

fn button_variants(_: &SinkState, p: &Pal, t: &Type) -> El {
    stack(
        8.0,
        BUTTON_VARIANTS
            .iter()
            .map(|(name, v)| {
                // `grid-cols-[auto_repeat(3,max-content)] w-full`: the label column takes the slack.
                row().w_full().items_center().gap(12.0).children([
                    inline_metadata(name, p, t).grow(1.0),
                    btn(&format!("{name}-save"), "Save").variant(*v).build(p, t),
                    btn(&format!("{name}-disabled"), "Save").variant(*v).disabled(true).build(p, t),
                    btn(&format!("{name}-busy"), "Saving…")
                        .variant(*v)
                        .icon(&lucide::LOADER_CIRCLE)
                        .disabled(true)
                        .build(p, t)
                        .busy(true),
                ])
            })
            .collect(),
    )
}

fn button_sizes(_: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        btn("small", "Small").size(Size::Small).build(p, t),
        btn("medium", "Medium").size(Size::Medium).build(p, t),
        btn("large", "Large").size(Size::Large).build(p, t),
        btn("add", "Add").icon(&lucide::PLUS).icon_only().build(p, t),
        btn("notifications", "Notifications")
            .variant(ButtonVariant::Bar)
            .size(Size::Small)
            .icon(&lucide::BELL)
            .icon_only()
            .pressed(true)
            .build(p, t),
        btn("press-feedback", "Press feedback").variant(ButtonVariant::Accent).press_feedback(true).build(p, t),
        btn("button-link", "Button link").variant(ButtonVariant::Transparent).as_link().build(p, t),
        {
            let divider = p.fill_accent.foreground;
            let mut group = row().key("action-group").squircle(RADII.button).clip_rounded(BUTTON_CORNER).children([
                btn("allow-once", "Allow once").variant(ButtonVariant::Accent).size(Size::Small).build(p, t).flush(),
                btn("allow-more", "More allow scopes")
                    .variant(ButtonVariant::Accent)
                    .size(Size::Small)
                    .icon(&lucide::CHEVRON_DOWN)
                    .icon_only()
                    .build(p, t)
                    .flush()
                    .border_sides([0.0, 0.0, 0.0, 1.0], divider.alpha(divider.a * 0.25)),
            ]);
            for sh in control_shadows(p) {
                group = group.box_shadow(sh);
            }
            group
        },
    ])
}

// ---- inputs ----

fn inputs(s: &SinkState, p: &Pal, t: &Type) -> El {
    let placeholder = s.page.pick("Search chats", WORST.long_path);
    stack(
        8.0,
        vec![
            text::label("empty-label", "Empty", p, t),
            field::input(
                "input-empty",
                "Empty",
                &s.input_empty,
                |s: &mut SinkState| &mut s.input_empty,
                placeholder,
                (false, false),
                no_focus(),
                p,
                t,
            ),
            field::input(
                "input-filled",
                "Filled",
                &s.input_filled,
                |s: &mut SinkState| &mut s.input_filled,
                "",
                (false, false),
                no_focus(),
                p,
                t,
            ),
            field::input(
                "input-disabled",
                "Disabled",
                &s.input_disabled,
                |s: &mut SinkState| &mut s.input_disabled,
                "",
                (false, true),
                no_focus(),
                p,
                t,
            ),
            field::input(
                "input-invalid",
                "Invalid",
                &s.input_invalid,
                |s: &mut SinkState| &mut s.input_invalid,
                "",
                (true, false),
                no_focus(),
                p,
                t,
            ),
        ],
    )
}

fn textarea_access(i: usize) -> fn(&mut SinkState) -> &mut TextEdit {
    match i {
        0 => |s| &mut s.textareas[0],
        1 => |s| &mut s.textareas[1],
        2 => |s| &mut s.textareas[2],
        3 => |s| &mut s.textareas[3],
        _ => |s| &mut s.textareas[4],
    }
}

fn textareas(s: &SinkState, p: &Pal, t: &Type) -> El {
    let names = ["Empty textarea", "Filled textarea", "Compact textarea", "Disabled textarea", "Invalid textarea"];
    stack(
        8.0,
        names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let placeholder = match i {
                    0 => "Add instructions",
                    2 => "Compact",
                    _ => "",
                };
                field::textarea(
                    &format!("textarea-{i}"),
                    name,
                    &s.textareas[i],
                    textarea_access(i),
                    placeholder,
                    (i == 4, i == 3),
                    if i == 2 { Density::Compact } else { Density::Default },
                    no_focus(),
                    p,
                    t,
                )
            })
            .collect(),
    )
}

fn selects(s: &SinkState, p: &Pal, t: &Type) -> El {
    let value = match s.select.as_str() {
        "fast" => "Fast",
        "deep" => "Deep",
        _ => s.page.pick("Balanced", WORST.long_model),
    };
    stack(
        8.0,
        vec![
            field::select_trigger(
                "select-thinking",
                "Thinking",
                value,
                false,
                (SelectSize::Default, false),
                |_: &mut SinkState| {},
                p,
                t,
            ),
            field::select_trigger(
                "select-path",
                "Path format",
                "End",
                false,
                (SelectSize::Small, false),
                |_: &mut SinkState| {},
                p,
                t,
            ),
            field::select_trigger(
                "select-disabled",
                "Disabled select",
                "Disabled",
                false,
                (SelectSize::Default, true),
                |_: &mut SinkState| {},
                p,
                t,
            ),
        ],
    )
}

fn list_search(s: &SinkState, p: &Pal, t: &Type) -> El {
    let search = |key: &'static str, noun: &'static str, full_width: bool| ListSearch {
        key,
        noun,
        placeholder: full_width.then_some(s.page.pick("Search settings", WORST.long_filter)),
        aria_label: None,
        edit: &s.query,
        access: |s: &mut SinkState| &mut s.query,
        full_width,
        clearable: true,
        clear_label: None,
        focus: no_focus(),
    };
    stack(
        8.0,
        vec![
            search("search-models", "models", false).build(p, t),
            search("search-settings", "settings", true).build(p, t),
        ],
    )
}

// ---- choices ----

fn switches(_: &SinkState, p: &Pal, _t: &Type) -> El {
    wrap(vec![
        controls::switch("switch-off", "Off", false, |_: &mut SinkState| {}, p),
        controls::switch("switch-on", "On", true, |_: &mut SinkState| {}, p),
        dim(controls::switch("switch-disabled-off", "Disabled off", false, |_: &mut SinkState| {}, p)),
        dim(controls::switch("switch-disabled-on", "Disabled on", true, |_: &mut SinkState| {}, p)),
    ])
}

fn checkboxes(s: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        controls::checkbox("check-off", "Unchecked", false, false, |_: &mut SinkState| {}, p, t),
        controls::checkbox(
            "check-toggle",
            s.page.pick("Toggle me", WORST.multilingual),
            s.checked,
            false,
            |s: &mut SinkState| s.checked = !s.checked,
            p,
            t,
        ),
        // React dims only the box of a disabled checkbox, never its label.
        controls::checkbox("check-disabled", "Disabled", true, true, |_: &mut SinkState| {}, p, t),
    ])
}

fn radios(_: &SinkState, p: &Pal, t: &Type) -> El {
    let item = |value: &str, label: &str, checked: bool, disabled: bool| {
        let r = row()
            .key(format!("busy-{value}"))
            .role("radio")
            .label(label.to_owned())
            .checked(checked)
            .items_center()
            .gap(8.0)
            .child(controls::radio_dot(checked, p))
            .child(text::styled(label, Step::Regular, Ink::Primary, p, t));
        if disabled { dim(r) } else { r.focusable(checked) }
    };
    col().role("radiogroup").label("Busy sends").gap(8.0).children([
        item("queue", "Queue", true, false),
        item("steer", "Steer", false, false),
        item("off", "Unavailable", false, true),
    ])
}

fn radio_choice_cards(s: &SinkState, p: &Pal, t: &Type) -> El {
    let cards = [
        ChoiceCard {
            value: "ask".into(),
            title: s.page.pick("Ask before running", WORST.long_name).into(),
            description: s.page.pick("Review commands and edits before Aiden applies them.", WORST.long_path).into(),
            badge: Some(("Recommended".into(), BadgeColor::Blue)),
        },
        ChoiceCard {
            value: "full".into(),
            title: "Full access".into(),
            description: "Run workspace commands without pausing for approval.".into(),
            badge: Some(("Elevated".into(), BadgeColor::Warning)),
        },
        ChoiceCard {
            value: "locked".into(),
            title: "Managed by organization".into(),
            description: "Unavailable in this profile.".into(),
            badge: None,
        },
    ];
    controls::radio_cards_with_disabled(
        "approval",
        "Approval policy",
        &cards,
        &s.choice_card,
        &["locked"],
        |s: &mut SinkState, v: &str| s.choice_card = v.to_owned(),
        p,
        t,
    )
}

fn segmented_tabs(s: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        controls::segmented(
            "filter",
            "Filter",
            &[Choice::new("all", "All"), Choice::new("active", "Active"), Choice::new("paused", "Paused")],
            &s.segment,
            |s: &mut SinkState, v: &str| s.segment = v.to_owned(),
            p,
            t,
        ),
        dim(controls::segmented(
            "filter-disabled",
            "Disabled filter",
            &[Choice::new("all", "Disabled")],
            "all",
            |_: &mut SinkState, _: &str| {},
            p,
            t,
        )),
        controls::tabs(
            "sections",
            "Sections",
            &[Choice::new("general", "General"), Choice::new("advanced", "Advanced")],
            &s.tab,
            |s: &mut SinkState, v: &str| s.tab = v.to_owned(),
            p,
            t,
        ),
    ])
}

fn slider_progress(s: &SinkState, p: &Pal, t: &Type) -> El {
    let label = format!("{}%", s.slider);
    stack(
        12.0,
        vec![
            controls::slider(
                "volume",
                "Volume",
                s.slider,
                (0.0, 100.0, 1.0),
                Some(&label),
                false,
                |s: &mut SinkState, v| s.slider = v,
                p,
                t,
            ),
            controls::slider(
                "slider-disabled",
                "Disabled",
                60.0,
                (0.0, 100.0, 1.0),
                None,
                true,
                |_: &mut SinkState, _| {},
                p,
                t,
            ),
            controls::progress("download", "Download", Some(65.0), p),
            controls::progress("preparing", "Preparing", None, p),
        ],
    )
}

// ---- status ----

const BADGE_COLORS: [(&str, BadgeColor); 5] = [
    ("gray", BadgeColor::Gray),
    ("green", BadgeColor::Green),
    ("red", BadgeColor::Red),
    ("blue", BadgeColor::Blue),
    ("warning", BadgeColor::Warning),
];

fn badges(_: &SinkState, p: &Pal, t: &Type) -> El {
    let plain = BADGE_COLORS.iter().map(|(name, c)| text::badge(*name, *c, false, p, t));
    let with_icon = BADGE_COLORS.iter().map(|(name, c)| text::badge_icon(*name, Some(&lucide::BELL), *c, false, p, t));
    wrap(plain.chain(with_icon).collect())
}

fn badges_compact(s: &SinkState, p: &Pal, t: &Type) -> El {
    let mut items: Vec<El> = BADGE_COLORS
        .iter()
        .map(|(name, c)| {
            let label = match *name {
                "warning" => "Needs you",
                "blue" => "Beta",
                other => other,
            };
            text::badge(label, *c, true, p, t)
        })
        .collect();
    items.push(text::badge_icon(
        s.page.pick("12", WORST.huge_count),
        Some(&lucide::BELL),
        BadgeColor::Blue,
        true,
        p,
        t,
    ));
    wrap(items)
}

fn statuses(_: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![text::status("Connected", false, p, t), text::status("Failed", true, p, t)])
}

fn callouts(s: &SinkState, p: &Pal, t: &Type) -> El {
    let body = s.page.pick("A short explanation of what happened.", WORST.long_path);
    let tones = [
        ("neutral", None),
        ("blue", Some(Tone::Accent)),
        ("green", Some(Tone::Green)),
        ("warning", Some(Tone::Warning)),
        ("red", Some(Tone::Red)),
    ];
    stack(8.0, tones.iter().map(|(name, tone)| text::callout(*name, Some(body.into()), *tone, p, t)).collect())
}

fn composer_banners(s: &SinkState, p: &Pal, t: &Type) -> El {
    let small = |key: &str, label: &str, variant| btn(key, label).size(Size::Small).variant(variant).build(p, t);
    let notice = |key: &str, summary: &str, details: Option<&str>| {
        let ui = &s.banner_details;
        banner_notice_text(
            key,
            summary,
            details.map(str::to_owned),
            "View full notice details",
            ui,
            SinkState::banner_details,
            p,
            t,
        )
    };
    let missing = ComposerBanner::new("banner-folder")
        .tone(BannerTone::Warning)
        .icon(&lucide::TRIANGLE_ALERT)
        .title("Workspace folder missing")
        .body(notice(
            "banner-folder-notice",
            s.page.pick("The original workspace directory could not be found.", WORST.long_path),
            Some(s.page.pick("Select a replacement folder or restore the worktree to continue.", WORST.long_path)),
        ))
        .actions(
            row().items_center().gap(6.0).children([
                small("banner-choose", "Choose folder", ButtonVariant::Filled),
                btn("banner-dismiss", "Dismiss")
                    .size(Size::Small)
                    .variant(ButtonVariant::Transparent)
                    .icon(&lucide::X)
                    .icon_only()
                    .build(p, t),
            ]),
        );
    let queued = ComposerBanner::new("banner-queued").tone(BannerTone::Info).icon(&lucide::INFO).body(notice(
        "banner-queued-notice",
        s.page.pick("1 follow-up queued while this run finishes.", WORST.multilingual),
        None,
    ));
    let detached = ComposerBanner::new("banner-detached")
        .body(notice(
            "banner-detached-notice",
            s.page.pick("Detached banner for floating windows.", WORST.long_name),
            None,
        ))
        .actions(small("banner-clear", "Clear", ButtonVariant::Transparent));
    let reduced = s.reduced_motion();
    let attached = BannerStack::new("banners-attached")
        .reduced_motion(reduced)
        .slot(BannerSlot::banner(BannerGroup::Environment, missing))
        .slot(BannerSlot::banner(BannerGroup::Status, queued));
    let floating = BannerStack::new("banners-detached")
        .layout(BannerSurface::Detached)
        .reduced_motion(reduced)
        .slot(BannerSlot::banner(BannerGroup::Status, detached));
    stack(12.0, [attached, floating].into_iter().filter_map(|banners| banners.build(p, t)).collect())
}

fn empty_state_stat(s: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        text::empty_state(
            "No chats yet",
            Some("Start one from the message box.".into()),
            Some(btn("new-chat", "New chat").variant(ButtonVariant::Accent).build(p, t)),
            true,
            p,
            t,
        ),
        data::stat("Tokens", s.page.pick("12.4k", WORST.huge_count), Some(0.12), Some("this week"), p, t),
        data::stat("Cost", s.page.pick("$3.10", WORST.huge_cost), Some(-0.4), None, p, t),
    ])
}

const SINK_MARKS: [ActivityMark; 7] = [
    ActivityMark::TriStep,
    ActivityMark::QuadShuffle,
    ActivityMark::Compose,
    ActivityMark::ScanGrid,
    ActivityMark::Glance,
    ActivityMark::Bounce,
    ActivityMark::HelixDuplex,
];

fn marks_case(s: &SinkState, p: &Pal, t: &Type) -> El {
    let reduced = s.reduced_motion();
    let mark = |m: ActivityMark, label: &str, active: bool, ink: rune::Color| {
        let props = MarkProps { size: 18.0, active, ..MarkProps::new(m) };
        row().items_center().gap(6.0).child(activity_mark::view(props, ink, reduced, 0.0)).child(text::styled(
            label,
            Step::Small,
            Ink::Secondary,
            p,
            t,
        ))
    };
    let mut marks_row: Vec<El> = SINK_MARKS.iter().map(|m| mark(*m, m.as_str(), true, p.text)).collect();
    marks_row.push(mark(ActivityMark::TriStep, "frozen", false, p.text3));
    let mut logos: Vec<El> = ["anthropic", "openai", "google", "openrouter"]
        .iter()
        .filter_map(|slug| marks::provider_icon(slug, 16.0, p))
        .collect();
    logos.push(
        el().size(16.0, 16.0).radius(RADII.xs).fill(p.control).items_center().justify_center().child(text::styled(
            "N",
            Step::Mini,
            Ink::Secondary,
            p,
            t,
        )),
    );
    logos.push(vertical_separator(p));
    logos.push(row().items_center().gap(6.0).child(marks::memory_card_icon(16.0, p)).child(text::styled(
        "Memory",
        Step::Small,
        Ink::Primary,
        p,
        t,
    )));
    stack(12.0, vec![wrap(marks_row), wrap(logos)])
}

fn error_view(_: &SinkState, p: &Pal, t: &Type) -> El {
    col()
        .w_full()
        .h(224.0)
        .radius(RADII.card)
        .fill(p.background)
        .clip_rounded(RADII.card)
        .items_center()
        .justify_center()
        .child(text::error_view(None, btn("retry", "Try again").build(p, t), p, t))
}

fn text_ladder(s: &SinkState, p: &Pal, t: &Type) -> El {
    let ladder = [
        ("heading1", Step::Heading1),
        ("heading2", Step::Heading2),
        ("large-strong", Step::LargeStrong),
        ("strong", Step::Strong),
        ("regular", Step::Regular),
        ("small", Step::Small),
        ("small-strong", Step::SmallStrong),
        ("mini", Step::Mini),
    ];
    let mut rows: Vec<El> = ladder
        .iter()
        .map(|(name, step)| {
            let words = if *name == "strong" { s.page.pick(name, WORST.multilingual) } else { name };
            text::styled(words, *step, Ink::Primary, p, t).truncate()
        })
        .collect();
    let colors = vec![
        text::styled("primary", Step::Regular, Ink::Primary, p, t),
        text::styled("secondary", Step::Regular, Ink::Secondary, p, t),
        text::styled("tertiary", Step::Regular, Ink::Tertiary, p, t),
        rune::text(String::from("quaternary")).font(t.regular).color(p.text4),
        text::styled("red", Step::Regular, Ink::Red, p, t),
        rune::text(String::from("status-red")).font(t.regular).color(p.status(Tone::Red).ink),
        rune::text(String::from("accent-text")).font(t.regular).color(p.accent_text),
        rune::text(String::from("match")).font(t.regular).color(p.match_text),
    ];
    rows.push(row().flex_wrap().gap(12.0).children(colors));
    rows.push(inline_metadata(s.page.pick("Edited 2 minutes ago", WORST.huge_usage), p, t));
    rows.push(text::separator(p).my(8.0));
    rows.push(row().items_center().gap(8.0).children([
        text::kbd("⌘", p, t).key("kbd-cmd"),
        text::kbd("K", p, t).key("kbd-k"),
        vertical_separator(p),
        marks::aiden_icon(16.0, p),
    ]));
    stack(4.0, rows)
}

// ---- overlays (closed, as the React sink renders them) ----

fn popover_anchor(_: &SinkState, p: &Pal, t: &Type) -> El {
    row().items_center().gap(12.0).children([
        text::styled("Anchor", Step::Small, Ink::Secondary, p, t).key("anchor"),
        btn("open-at-anchor", "Open at the anchor")
            .variant(ButtonVariant::Muted)
            .on_press(opens(PageOverlay::Anchored))
            .build(p, t),
    ])
}

fn tooltip_hint_hovercard(_: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        btn("copy-link", "Copy link").icon(&lucide::COPY).icon_only().build(p, t),
        overlay::info_hint_trigger("hint", "context usage", false, p),
        btn("hover-details", "Hover for details").variant(ButtonVariant::Transparent).build(p, t),
    ])
}

fn popover_case(s: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![overlay::menu_trigger(
        btn("open-popover", "Open popover").on_press(opens(PageOverlay::Popover)).build(p, t),
        s.page.shows(PageOverlay::Popover),
    )])
}

fn dropdown_case(s: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![overlay::menu_trigger(
        btn("open-menu", "Open menu").on_press(opens(PageOverlay::Menu)).build(p, t),
        s.page.shows(PageOverlay::Menu),
    )])
}

fn context_menu_case(_: &SinkState, p: &Pal, t: &Type) -> El {
    el().key("context-target")
        .w_full()
        .h(64.0)
        .radius(RADII.card)
        .fill(p.control)
        .items_center()
        .justify_center()
        .child(text::styled("Right-click here", Step::Small, Ink::Secondary, p, t))
}

fn dialog_case(_: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        btn("open-dialog", "Open dialog").on_press(opens(PageOverlay::Dialog)).build(p, t),
        btn("busy-dialog", "Busy dialog").on_press(opens(PageOverlay::BusyDialog)).build(p, t),
        btn("confirm-off", "Confirm off").on_press(opens(PageOverlay::BlockedDialog)).build(p, t),
        btn("delete", "Delete…").variant(ButtonVariant::Destructive).on_press(opens(PageOverlay::Alert)).build(p, t),
    ])
}

fn toasts(kind: ToastKind, title: &'static str, undo: bool) -> impl Fn(&mut SinkState, &mut Tx) + 'static {
    move |s, _| {
        let action = undo.then(|| ToastAction { label: "Undo".into(), id: "undo".into() });
        s.toasts.push(ToastSpec { kind, title: title.into(), action, ..ToastSpec::default() }, 52.0, 0.0);
    }
}

fn toasts_case(_: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![
        btn("toast", "Toast").on_press(toasts(ToastKind::Normal, "Copied to clipboard", false)).build(p, t),
        btn("toast-success", "Success").on_press(toasts(ToastKind::Success, "Saved", false)).build(p, t),
        btn("toast-error", "Error").on_press(toasts(ToastKind::Error, "Couldn't save", false)).build(p, t),
        btn("toast-action", "With action").on_press(toasts(ToastKind::Normal, "Marked done", true)).build(p, t),
    ])
}

fn sidebar_row(i: usize, p: &Pal, t: &Type) -> El {
    let rows = [
        shell::sidebar_list_item(
            "row-selected",
            "Selected chat",
            None,
            None,
            true,
            false,
            |_: &mut SinkState| {},
            p,
            t,
        ),
        shell::sidebar_list_item(
            "row-icon",
            "Chat with an icon",
            Some(&lucide::BELL),
            None,
            false,
            false,
            |_: &mut SinkState| {},
            p,
            t,
        ),
        shell::sidebar_list_item(
            "row-trailing",
            "Chat with trailing",
            None,
            Some((text::badge("2", BadgeColor::Blue, false, p, t), "2")),
            false,
            false,
            |_: &mut SinkState| {},
            p,
            t,
        ),
        shell::sidebar_list_item(
            "row-disabled",
            "Disabled chat",
            None,
            None,
            false,
            true,
            |_: &mut SinkState| {},
            p,
            t,
        ),
    ];
    rows.into_iter().nth(i).unwrap_or_else(el)
}

/// The sidebar rows the React sink draws, as a virtual `SidebarListGroup` in a scroll area.
const SIDEBAR_ROW_KEYS: [&str; 4] = ["row-selected", "row-icon", "row-trailing", "row-disabled"];

fn sidebar_rows(_: &SinkState, p: &Pal, t: &Type) -> El {
    let (rp, rt) = (*p, *t);
    // The sidebar's scroll viewport, sized to its rows (the React case has no scroll of its own).
    col().key("today-scroll").w_full().max_h(600.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(
        shell::sidebar_list_group(
            "today",
            Some("Today"),
            SIDEBAR_ROW_KEYS.len(),
            command::row_key_fn(|_: &SinkState, i| SIDEBAR_ROW_KEYS[i].into()),
            move |_: &SinkState, i| sidebar_row(i, &rp, &rt),
            p,
            t,
        ),
    )
}

fn datatable_disclosure(s: &SinkState, p: &Pal, t: &Type) -> El {
    let columns = [
        Column { key: "model".into(), label: "Model".into(), align_end: false },
        Column { key: "tokens".into(), label: "Tokens".into(), align_end: true },
    ];
    let rows = vec![
        vec![s.page.pick("Fast", WORST.long_model).to_owned(), s.page.pick("1,204", WORST.huge_count).to_owned()],
        vec!["Deep".to_owned(), "88,310".to_owned()],
    ];
    wrap(vec![
        data::data_table("Models", &columns, &rows, p, t).w_full(),
        data::disclosure(
            "details",
            "Show details",
            s.disclosure_open,
            text::styled("Folded content stays out of the way until opened.", Step::Small, Ink::Secondary, p, t),
            |s: &mut SinkState| s.disclosure_open = !s.disclosure_open,
            p,
            t,
        ),
    ])
}

fn command_case(s: &SinkState, p: &Pal, t: &Type) -> El {
    wrap(vec![overlay::menu_trigger(
        btn("open-command", "Open command list").on_press(opens(PageOverlay::Command)).build(p, t),
        s.page.shows(PageOverlay::Command),
    )])
}

fn settings_page(s: &SinkState, p: &Pal, t: &Type) -> El {
    let chrome = Chrome::Settings;
    let group = settings::field_set_with(
        "group",
        "Group",
        settings::FieldSetHead {
            hint: Some(overlay::info_hint_trigger("group-hint", "this group", false, p)),
            action: Some(
                btn("group-action", "Group action").size(Size::Small).variant(ButtonVariant::Muted).build(p, t),
            ),
        },
        None,
        vec![
            settings::field(
                "trailing-switch",
                "Trailing switch",
                Some("A row with a direct switch keeps it on the right."),
                controls::switch("trailing-switch-control", "Trailing switch", true, |_: &mut SinkState| {}, p),
                FieldLayout::Trailing,
                chrome,
                p,
                t,
            ),
            settings::field_with(
                "text-field",
                "Text field",
                Some(overlay::info_hint_trigger("text-field-hint", "text field", false, p)),
                None,
                field::input(
                    "text-field-input",
                    "Text field",
                    &s.settings_text,
                    |s: &mut SinkState| &mut s.settings_text,
                    s.page.pick("Value", WORST.long_model),
                    (false, false),
                    no_focus(),
                    p,
                    t,
                ),
                FieldLayout::Split,
                chrome,
                p,
                t,
            ),
            settings::field(
                "disabled-row",
                "Disabled row",
                Some("Controls show their disabled state."),
                dim(controls::switch("disabled-row-control", "Disabled row", false, |_: &mut SinkState| {}, p)),
                FieldLayout::Trailing,
                chrome,
                p,
                t,
            ),
            settings::field(
                "vertical-row",
                "Vertical row",
                Some("Editors and lists stack under the label."),
                field::textarea(
                    "vertical-row-input",
                    "Vertical row",
                    &s.settings_notes,
                    |s: &mut SinkState| &mut s.settings_notes,
                    "Notes",
                    (false, false),
                    Density::Default,
                    no_focus(),
                    p,
                    t,
                ),
                FieldLayout::Vertical,
                chrome,
                p,
                t,
            ),
        ],
        chrome,
        p,
        t,
    );
    let row_buttons = settings::field_set(
        "row-buttons",
        "Interactive row buttons",
        None,
        vec![
            settings::field_row_button(
                "workspace-memory",
                Some(rune::icon(&aiden_icons::MEMORY_CARD, 16.0)),
                s.page.pick("Workspace memory", WORST.long_name),
                Some(s.page.pick("Inset focus ring and flush row hover inside a grouped card.", WORST.long_path)),
                Some((
                    row()
                        .items_center()
                        .gap(8.0)
                        .child(text::badge("Active", BadgeColor::Green, true, p, t))
                        .child(text::glyph(&lucide::CHEVRON_RIGHT, 16.0, p.text3).a11y_hidden()),
                    "Active",
                )),
                |_: &mut SinkState| {},
                p,
                t,
            ),
            dim(settings::field_row_button(
                "disabled-row-button",
                Some(rune::icon(&lucide::FLASK_CONICAL, 16.0)),
                "Disabled row button",
                Some("Disabled rows dim cleanly without losing layout."),
                None,
                |_: &mut SinkState| {},
                p,
                t,
            )),
        ],
        chrome,
        p,
        t,
    );
    let fold = |key: &str, title: &str, summary: &str, badge: Option<(&str, BadgeColor)>, i: usize, body: El| {
        settings::settings_disclosure(
            key,
            title,
            Some(summary),
            badge,
            s.folds[i],
            body,
            move |s: &mut SinkState| s.folds[i] = !s.folds[i],
            Chrome::Settings,
            p,
            t,
        )
    };
    stack(
        24.0,
        vec![
            col().gap(4.0).children([
                text::heading(s.page.pick("Settings page", "Narrow 360px Settings container"), 1, Step::Heading1, p, t),
                text::styled(
                    s.page.pick("The shared heading, grouped cards, rows and folds.", WORST.long_path),
                    Step::Regular,
                    Ink::Secondary,
                    p,
                    t,
                ),
            ]),
            // `SettingsPageTabs` for the first tabbed page (Subagents), as the React sink picks it.
            controls::tabs(
                "subagents-tabs",
                "Subagents",
                &[
                    Choice::new("models", "Models & Scope"),
                    Choice::new("agents", "Agents"),
                    Choice::new("watchdog", "Watchdog & Verification"),
                ],
                "models",
                |_: &mut SinkState, _: &str| {},
                p,
                t,
            ),
            col().role("tabpanel").label("Models & Scope").child(inline_metadata("Panel for subagentModels", p, t)),
            group,
            row_buttons,
            fold(
                "folded-group",
                "Folded group",
                "Two reference rows inside",
                None,
                0,
                settings::field(
                    "inside-fold",
                    "Inside the fold",
                    None,
                    btn("fold-action", "Action").size(Size::Small).build(p, t),
                    FieldLayout::Trailing,
                    chrome,
                    p,
                    t,
                ),
            ),
            fold(
                "badge-fold",
                "Fold with a badge",
                "Opens by default",
                Some(("Needs attention", BadgeColor::Warning)),
                1,
                settings::field(
                    "visible-row",
                    "Visible row",
                    None,
                    controls::switch("visible-row-control", "Visible row", false, |_: &mut SinkState| {}, p),
                    FieldLayout::Trailing,
                    chrome,
                    p,
                    t,
                ),
            ),
            col().mt(8.0).gap(4.0).children([
                row().items_center().gap(6.0).children([
                    text::heading("Custom page heading", 1, Step::Heading1, p, t),
                    overlay::info_hint_trigger("page-hint", "custom page heading", false, p),
                    el().grow(1.0),
                    btn("page-action", "Page action").size(Size::Small).variant(ButtonVariant::Muted).build(p, t),
                ]),
                text::styled(
                    "Pages with their own hint or trailing actions share this layout.",
                    Step::Small,
                    Ink::Secondary,
                    p,
                    t,
                ),
            ]),
        ],
    )
}

// ---- rune-only open overlays ----

/// The sink's overlay motion: Aiden's reduced-motion setting under the story's variant.
fn sink_motion(s: &SinkState) -> Motion {
    Motion::new(s.reduced_motion())
}

fn closing_actions<'a>(key: &'a str, confirm: &'a str, destructive: bool) -> DialogActions<'a, SinkState> {
    DialogActions {
        key,
        cancel_label: None,
        confirm_label: Some(confirm),
        confirm_hidden: false,
        confirm_disabled: false,
        confirm_destructive: destructive,
        on_cancel: Box::new(|s: &mut SinkState, _: &mut Tx| s.page.close()),
        on_confirm: Box::new(|s: &mut SinkState, _: &mut Tx| s.page.close()),
    }
}

pub(crate) fn dialog_overlay(s: &SinkState, p: &Pal, t: &Type, viewport: (f32, f32)) -> El {
    let mut state = DialogState::new();
    state.busy = s.page.shows(PageOverlay::BusyDialog);
    state.allow_cancel_while_busy = true;
    let body = field::input(
        "chat-name",
        "Chat name",
        &s.chat_name,
        |s: &mut SinkState| &mut s.chat_name,
        "",
        (false, false),
        no_focus(),
        p,
        t,
    );
    let mut actions = closing_actions("dialog", "Rename", false);
    actions.confirm_disabled = s.page.shows(PageOverlay::BlockedDialog);
    let footer = overlay::dialog_footer(actions, &state, p, t);
    overlay::dialog(
        DialogFrame {
            key: "rename-dialog",
            title: "Rename chat",
            description: Some("Names show in the sidebar and the palette."),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        body,
        Some(footer),
        |s: &mut SinkState, _: &mut Tx| s.page.close(),
        &sink_motion(s),
        p,
        t,
    )
}

pub(crate) fn alert_overlay(s: &SinkState, p: &Pal, t: &Type, viewport: (f32, f32)) -> El {
    let state = DialogState::new();
    let footer = overlay::dialog_footer(closing_actions("alert", "Delete", true), &state, p, t);
    overlay::alert_dialog(
        AlertFrame {
            key: "delete-alert",
            title: "Delete this chat?",
            description: Some("This can't be undone."),
            layer: DialogLayer::Modal,
            viewport,
        },
        &state,
        None,
        footer,
        |s: &mut SinkState, _: &mut Tx| s.page.close(),
        &sink_motion(s),
        p,
        t,
    )
}

/// The React sink's dropdown menu, entry for entry.
fn menu_entries(s: &SinkState) -> Vec<MenuEntry> {
    vec![
        MenuEntry::Label("Chat".into()),
        MenuItem::new("rename", "Rename").into(),
        MenuItem::new("share", "Share (unavailable)").disabled(true).into(),
        MenuEntry::Checkbox {
            item: MenuItem::new("pinned", "Pinned"),
            checked: s.page.pinned,
            sublabel: Some("Keeps it at the top".into()),
        },
        MenuEntry::Separator,
        MenuEntry::Radio { item: MenuItem::new("recent", "Recent first"), checked: !s.page.by_name },
        MenuEntry::Radio { item: MenuItem::new("name", "By name"), checked: s.page.by_name },
        MenuEntry::Sub { item: MenuItem::new("move", "Move to"), open: false },
        MenuEntry::Separator,
        MenuItem::new("delete", "Delete").icon(&aiden_icons::lucide::TRASH_2).tone(MenuTone::Red).into(),
    ]
}

pub(crate) fn menu_overlay(s: &SinkState, p: &Pal, t: &Type, _: (f32, f32)) -> El {
    overlay::menu(
        "chat-menu",
        "open-menu",
        &menu_entries(s),
        s.page.highlighted,
        MenuHandlers {
            select: Rc::new(|s: &mut SinkState, id: &str, _: &mut Tx| {
                match id {
                    "pinned" => s.page.pinned = !s.page.pinned,
                    "recent" | "name" => s.page.by_name = id == "name",
                    _ => {}
                }
                s.page.close();
            }),
            highlight: Rc::new(|s: &mut SinkState, row| s.page.highlighted = row),
            dismiss: Box::new(|s: &mut SinkState, _: &mut Tx| s.page.close()),
        },
        &sink_motion(s),
        p,
        t,
    )
}

pub(crate) fn popover_overlay(s: &SinkState, p: &Pal, t: &Type, _: (f32, f32)) -> El {
    // `PopoverContent className="w-64 p-3"`: 256 wide with 12 padding, so the body is 232.
    let body = col().w(232.0).gap(8.0).children([
        text::styled("Popover content with a control.", Step::Small, Ink::Primary, p, t),
        field::input(
            "popover-field",
            "Popover field",
            &s.popover_field,
            |s: &mut SinkState| &mut s.popover_field,
            "Name",
            (false, false),
            no_focus(),
            p,
            t,
        ),
    ]);
    overlay::popover(
        "sink-popover",
        "open-popover",
        body,
        12.0,
        |s: &mut SinkState, _: &mut Tx| s.page.close(),
        &sink_motion(s),
        p,
    )
}

fn command_items() -> Vec<CommandItem> {
    let item = |id: &str, label: &str, group: &str| CommandItem {
        group: Some(group.to_owned()),
        ..CommandItem::new(id, label)
    };
    vec![
        item("new-chat", "New chat", "Chats"),
        item("search-chats", "Search chats", "Chats"),
        item("appearance", "Appearance", "Settings"),
        CommandItem { disabled: true, ..item("unavailable", "Unavailable", "Settings") },
    ]
}

pub(crate) fn command_overlay(s: &SinkState, p: &Pal, t: &Type, viewport: (f32, f32)) -> El {
    let items = command_items();
    let handlers = CommandHandlers {
        select: Rc::new(|s: &mut SinkState, _: &str, _: &mut Tx| s.page.close()),
        hover: Rc::new(|s: &mut SinkState, i| s.command.selected = i),
    };
    // `PopoverContent className="w-72 p-0"`.
    let body = col().w(288.0).children([
        command::command_input(
            "sink-command-input",
            "Type a command",
            &s.command,
            |s: &mut SinkState| &mut s.command,
            p,
            t,
        ),
        command::command_list("sink-command-list", &s.command, &items, "No results", viewport.1, &handlers, p, t),
    ]);
    overlay::popover(
        "sink-command",
        "open-command",
        body,
        0.0,
        |s: &mut SinkState, _: &mut Tx| s.page.close(),
        &sink_motion(s),
        p,
    )
}

fn tooltip_overlay(_: &SinkState, p: &Pal, t: &Type, _: (f32, f32)) -> El {
    overlay::tooltip("copy-link-tip", "copy-link", "Copy link", p, t)
}

fn info_hint_overlay(s: &SinkState, p: &Pal, t: &Type, _: (f32, f32)) -> El {
    overlay::info_hint_content(
        "hint-content",
        "hint",
        "How much of the model's context this chat uses.",
        &sink_motion(s),
        p,
        t,
    )
}

fn hover_card_overlay(s: &SinkState, p: &Pal, t: &Type, _: (f32, f32)) -> El {
    let body = col().gap(4.0).children([
        text::styled("Claude", Step::Strong, Ink::Primary, p, t),
        text::styled("A hover card with a short summary.", Step::Small, Ink::Secondary, p, t).wrap(),
    ]);
    overlay::hover_card("details-card", "hover-details", body, &sink_motion(s), p)
}

pub(crate) fn toast_overlay(s: &SinkState, p: &Pal, t: &Type, viewport: (f32, f32)) -> El {
    toast_view::toaster(
        &s.toasts,
        viewport.0,
        Rc::new(|s: &mut SinkState, id, _: &str, _: &mut Tx| s.toasts.dismiss(id, 0.0)),
        &sink_motion(s),
        p,
        t,
    )
}

fn split_view_overlay(s: &SinkState, p: &Pal, t: &Type, viewport: (f32, f32)) -> El {
    let sidebar = sidebar_rows(s, p, t);
    let page = col().padding(24.0).child(text::heading("Selected chat", 1, Step::Heading1, p, t));
    el().key("split").absolute(0.0, 0.0).size(viewport.0, viewport.1).fill(p.window_base).child(s.split.view(
        "split-view",
        sidebar,
        page,
        Rc::new(|s: &mut SinkState, event, _: &mut Tx| {
            s.split.step(&mut s.layers, event);
        }),
        &sink_motion(s),
        p,
    ))
}

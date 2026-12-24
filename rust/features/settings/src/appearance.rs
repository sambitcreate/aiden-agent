//! Settings → Appearance (`appearance-settings.tsx`, `styles.css:2135-2480`): the theme mode
//! cards, the ten theme tiles, Current theme, the Chat group, Chat width and Sidebar.
//!
//! Every edit applies at once (`preview_appearance`) and saves after 220 ms of quiet; a failed
//! save shows the banner with Retry. Mode changes run one at a time through the native theme
//! source: the radios never disable while one is pending, the newest choice wins, and a refused
//! mode puts the previous one back with a toast. Links, Inline visuals, Quick Chat, the Linux
//! Window group (D23) and the Inbox view are not in v0.1.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use aiden_theme::generated::RADII;
use aiden_theme::{
    AppearanceConfig, AppearanceMode, BusySend, ChatWidth, CollapseTiming, InlineVisuals, LinuxTitleBar, PRESETS,
    PresetId, Scheme, ThemeSelection, ThemeVariant, WorkDetails, effective_scheme, preset_variant,
    resolve_theme_tokens,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::pal::to_color;
use aiden_ui::{FocusExt, Pal};
use rune::{Color, El, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{OpenSelect, SettingsHost, SidebarView};
use crate::widgets::SelectValue;
use crate::widgets::{choice_ink, hex_color, option_key, roving, section_heading, with_shadows};

/// `scheduleSave`'s quiet period.
pub const SAVE_DEBOUNCE_MS: i64 = 220;

/// Copy, verbatim from `appearance-settings.tsx` and `sidebar-view-picker.tsx`.
pub mod copy {
    pub const TITLE: &str = "Appearance";
    pub const DESCRIPTION: &str =
        "Pick a theme, choose when Aiden uses its light or dark look, and set how wide conversations read.";
    pub const NOT_SAVED: &str = "Appearance changes are not saved.";
    pub const RETRY: &str = "Retry";
    pub const SAVE_FAILED: &str = "Aiden could not save appearance settings.";
    pub const MODE_FAILED: &str = "Aiden could not change the theme mode.";
    pub const THEME: &str = "Theme";
    pub const THEME_MODE: &str = "Theme mode";
    pub const THEMES: &str = "Themes";
    pub const CUSTOM: &str = "Custom";
    pub const CHAT: &str = "Chat";
    pub const WORK_DETAILS: &str = "Work details";
    pub const WORK_DETAILS_DESCRIPTION: &str = "Choose how much tool activity to show. Verbose keeps it open in history. Thinking always stays one line until you open it.";
    pub const COLLAPSE: &str = "When to collapse work details";
    pub const COLLAPSE_DESCRIPTION: &str = "Choose when to automatically collapse work previews. Verbose keeps them open; manual choices always take priority.";
    pub const TOOL_ACTIVITY: &str = "Show tool activity";
    pub const TOOL_ACTIVITY_DESCRIPTION: &str = "In Bot chats on this computer, show the steps a Bot takes while it works. They fold to one line when it finishes.";
    pub const LINKS_EMBEDDED: &str = "Open chat links in";
    pub const LINKS_DESCRIPTION_MAC: &str =
        "Local dev servers always open in Aiden. ⌘-click a link to open it in the other browser.";
    pub const LINKS_DESCRIPTION_OTHER: &str =
        "Local dev servers always open in Aiden. Ctrl-click a link to open it in the other browser.";
    pub const BUSY_SEND: &str = "Send behavior while busy";
    pub const BUSY_SEND_DESCRIPTION: &str = "Enter and the Send button use this default while a response runs. Cmd/Ctrl+Enter uses the other action. Steer accepts text only.";
    pub const CONTEXT_USAGE: &str = "Show context usage in composer";
    pub const CONTEXT_USAGE_DESCRIPTION: &str =
        "Show the token meter beside your message. Context details remain available in the workspace panel.";
    pub const INLINE_VISUALS: &str = "Inline visuals";
    pub const INLINE_VISUALS_DESCRIPTION: &str =
        "Let Aiden draw charts, diagrams, and interactive explainers in the chat.";
    pub const CHAT_WIDTH: &str = "Chat width";
    pub const CHAT_WIDTH_DESCRIPTION: &str = "Sets how wide messages and the composer can grow in the conversation.";
    pub const SIDEBAR: &str = "Sidebar";
    pub const SIDEBAR_DESCRIPTION: &str =
        "Chooses how the sidebar lists chats. The sidebar\u{2019}s Organize menu switches the same setting.";
    pub const BY_WORKSPACE: &str = "By workspace";
    pub const RECENT_ONLY: &str = "Recent only";
    pub const INBOX_BETA: &str = "Inbox (Beta)";
    /// The Inbox card's visible label; the Beta chip follows it (`SIDEBAR_VIEW_OPTIONS`).
    pub const INBOX: &str = "Inbox";
    pub const BETA: &str = "Beta";
    pub const DOCK_BADGE_DARWIN: &str = "Show Needs you count on the Dock icon";
    pub const DOCK_BADGE_OTHER: &str = "Show Needs you count on the app icon";
    /// `InboxDockBadgeSetting`'s description, with the local computer's noun.
    pub fn dock_badge_description(computer: &str) -> String {
        format!(
            "Counts what\u{2019}s in Needs you: chats and Bots waiting on you, on this {computer} and on paired computers that are online."
        )
    }
    pub const WINDOW: &str = "Window";
    pub const USE_SYSTEM_TITLE_BAR: &str = "Use system title bar";
    pub const USE_SYSTEM_TITLE_BAR_DESCRIPTION: &str =
        "Show your desktop's own title bar and menu bar instead of Aiden's window buttons.";
    pub const RESTART_HINT: &str = "Takes effect the next time you open Aiden.";

    /// `Current theme: <label>`.
    pub fn current_theme(label: &str) -> String {
        format!("Current theme: {label}")
    }
}

/// Element keys.
pub const PAGE_KEY: &str = "appearance-page";
pub const MODE_GROUP_KEY: &str = "appearance-mode";
pub const THEME_GROUP_KEY: &str = "appearance-theme";
pub const WIDTH_GROUP_KEY: &str = "appearance-width";
pub const SIDEBAR_GROUP_KEY: &str = "appearance-sidebar";
pub const BANNER_KEY: &str = "appearance-status";
pub const RETRY_KEY: &str = "appearance-retry";
pub const TOOL_ACTIVITY_KEY: &str = "appearance-tool-activity";
pub const CONTEXT_USAGE_KEY: &str = "appearance-context-usage";
pub const WORK_DETAILS_KEY: &str = "appearance-work-details";
pub const COLLAPSE_KEY: &str = "appearance-collapse";
pub const BUSY_SEND_KEY: &str = "appearance-busy-send";
pub const INLINE_VISUALS_KEY: &str = "appearance-inline-visuals";
pub const BROWSER_LINK_OPENING_KEY: &str = "appearance-browser-link-opening";
pub const WINDOW_GROUP_KEY: &str = "appearance-window";
pub const SYSTEM_TITLE_BAR_KEY: &str = "appearance-system-title-bar";
/// Optional dev/experimental Windfoil text renderer radio group (hidden by default; `W5B-4`).
pub const TEXT_RENDERER_GROUP_KEY: &str = "appearance-experimental-text-renderer";

/// The swatch key of a theme tile, carrying the scheme it previews (`data-preview-scheme`).
pub fn tile_swatch_key(preset: PresetId, scheme: Scheme) -> String {
    format!("appearance-tile-swatch-{}-{}", preset.as_str(), scheme.as_str())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobPhase {
    /// `setThemeSource(mode)` is running.
    Setting,
    /// A superseded job is putting the saved mode back.
    Restoring,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ModeJob {
    mode: AppearanceMode,
    revision: u64,
    phase: JobPhase,
}

/// The page's state: the appearance intent counter, the serialized mode jobs, and the
/// debounced save (`pendingSaveRef`, `saveTimerRef`, `requestedModeRef`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AppearanceUi {
    /// `beginAppearanceIntent()`'s counter.
    pub revision: u64,
    /// The mode just chosen, shown at once while the native change runs.
    pub requested: Option<(AppearanceMode, u64)>,
    queue: VecDeque<ModeJob>,
    running: Option<ModeJob>,
    /// The config waiting to be saved and its revision.
    pub pending_save: Option<(AppearanceConfig, u64)>,
    /// When the pending save runs (host clock, ms).
    pub save_due_ms: Option<i64>,
    /// The banner's message.
    pub save_error: Option<String>,
}

impl AppearanceUi {
    fn begin(&mut self) -> u64 {
        self.revision += 1;
        self.revision
    }
}

fn message_or(message: String, fallback: &str) -> String {
    if message.trim().is_empty() { fallback.to_owned() } else { message }
}

/// `update(updater)`: applies an edit to every window at once and schedules its save.
pub fn update(host: &mut dyn SettingsHost, edit: impl FnOnce(&mut AppearanceConfig)) {
    let Some(mut config) = host.appearance_config().cloned() else { return };
    let revision = host.settings_ui_mut().appearance.begin();
    edit(&mut config);
    apply_revision(host, config, revision);
}

fn apply_revision(host: &mut dyn SettingsHost, config: AppearanceConfig, revision: u64) {
    host.preview_appearance(&config);
    let due = host.now_ms() + SAVE_DEBOUNCE_MS;
    let ui = &mut host.settings_ui_mut().appearance;
    ui.pending_save = Some((config, revision));
    ui.save_due_ms = Some(due);
}

/// Runs a save whose quiet period has passed. The app calls it on its tick.
pub fn tick(host: &mut dyn SettingsHost) {
    let due = host.settings_ui().appearance.save_due_ms;
    if due.is_some_and(|due| host.now_ms() >= due) {
        flush(host);
    }
}

/// Saves the pending config now (`queueSave`): Retry, and leaving the page with unsaved edits.
pub fn flush(host: &mut dyn SettingsHost) {
    let ui = &mut host.settings_ui_mut().appearance;
    ui.save_due_ms = None;
    let Some((config, revision)) = ui.pending_save.clone() else { return };
    match host.save_appearance(&config) {
        Ok(()) => {
            let ui = &mut host.settings_ui_mut().appearance;
            if ui.pending_save.as_ref().is_some_and(|(_, r)| *r == revision) {
                ui.pending_save = None;
            }
            ui.save_error = None;
        }
        Err(message) => host.settings_ui_mut().appearance.save_error = Some(message_or(message, copy::SAVE_FAILED)),
    }
}

/// The banner's Retry.
pub fn retry(host: &mut dyn SettingsHost) {
    if host.settings_ui().appearance.pending_save.is_none() {
        return;
    }
    host.settings_ui_mut().appearance.save_error = None;
    flush(host);
}

/// A native theme-source change is running (the host owes [`theme_source_finished`]).
pub fn mode_change_running(host: &dyn SettingsHost) -> bool {
    host.settings_ui().appearance.running.is_some()
}

/// `changeMode`: claims the intent, shows the mode at once and queues the native change.
pub fn change_mode(host: &mut dyn SettingsHost, mode: AppearanceMode) {
    let Some(config) = host.appearance_config() else { return };
    let saved = config.mode;
    let ui = &host.settings_ui().appearance;
    let shown = ui.requested.map_or(saved, |(m, _)| m);
    if mode == shown {
        return;
    }
    let ui = &mut host.settings_ui_mut().appearance;
    let revision = ui.begin();
    ui.requested = Some((mode, revision));
    ui.queue.push_back(ModeJob { mode, revision, phase: JobPhase::Setting });
    start_next(host);
}

fn start_next(host: &mut dyn SettingsHost) {
    loop {
        let ui = &mut host.settings_ui_mut().appearance;
        if ui.running.is_some() {
            return;
        }
        let Some(job) = ui.queue.pop_front() else { return };
        if job.revision != ui.revision {
            // Stale when its turn came: it never runs.
            settle(ui, job.revision);
            continue;
        }
        ui.running = Some(job);
        host.request_theme_source(job.mode);
        return;
    }
}

fn settle(ui: &mut AppearanceUi, revision: u64) {
    if ui.requested.is_some_and(|(_, r)| r == revision) {
        ui.requested = None;
    }
}

/// The host's report that the running `setThemeSource` finished (`Err` carries its message).
pub fn theme_source_finished(host: &mut dyn SettingsHost, result: Result<(), String>) {
    let Some(job) = host.settings_ui_mut().appearance.running.take() else { return };
    let current = job.revision == host.settings_ui().appearance.revision;
    match (job.phase, result, current) {
        (JobPhase::Setting, Ok(()), true) => {
            if let Some(mut config) = host.appearance_config().cloned() {
                config.mode = job.mode;
                apply_revision(host, config, job.revision);
            }
        }
        (JobPhase::Setting, Ok(()), false) => {
            // Superseded: put the saved mode back before the next job runs.
            let saved = host.appearance_config().map_or(AppearanceMode::System, |c| c.mode);
            host.settings_ui_mut().appearance.running =
                Some(ModeJob { mode: saved, revision: job.revision, phase: JobPhase::Restoring });
            host.request_theme_source(saved);
            return;
        }
        (JobPhase::Setting, Err(message), true) => host.toast_error(&message_or(message, copy::MODE_FAILED), None),
        _ => {}
    }
    settle(&mut host.settings_ui_mut().appearance, job.revision);
    start_next(host);
}

/// `changeTheme`: both looks take the preset's variants.
pub fn change_theme(host: &mut dyn SettingsHost, preset: PresetId) {
    update(host, |c| {
        c.light = preset_variant(preset, Scheme::Light);
        c.dark = preset_variant(preset, Scheme::Dark);
    });
}

/// `changeChatWidth`.
pub fn change_chat_width(host: &mut dyn SettingsHost, width: ChatWidth) {
    if host.appearance_config().is_some_and(|c| c.chat_width == width) {
        return;
    }
    update(host, |c| c.chat_width = width);
}

/// The mode the radios show: the pending choice, else the saved one.
pub fn shown_mode(host: &dyn SettingsHost) -> Option<AppearanceMode> {
    let saved = host.appearance_config()?.mode;
    Some(host.settings_ui().appearance.requested.map_or(saved, |(m, _)| m))
}

/// The scheme the tiles preview: a just-requested Light or Dark, else the applied scheme.
pub fn tile_scheme(host: &dyn SettingsHost) -> Scheme {
    match host.settings_ui().appearance.requested {
        Some((AppearanceMode::Light, _)) => Scheme::Light,
        Some((AppearanceMode::Dark, _)) => Scheme::Dark,
        _ => effective_scheme(host.appearance_config().map_or(AppearanceMode::System, |c| c.mode), host.system_dark()),
    }
}

/// The preset both looks share, or `None` (Custom).
pub fn selected_preset(config: &AppearanceConfig) -> Option<PresetId> {
    match (config.light.preset, config.dark.preset) {
        (ThemeSelection::Preset(light), ThemeSelection::Preset(dark)) if light == dark => Some(light),
        _ => None,
    }
}

/// `appearanceSafetyIssues(config).length > 0`: the mode radios disable.
fn has_safety_issues(config: &AppearanceConfig) -> bool {
    !aiden_theme::theme_variant_safety_issues(&config.light, Scheme::Light).is_empty()
        || !aiden_theme::theme_variant_safety_issues(&config.dark, Scheme::Dark).is_empty()
}

/// The page body (heading is owned by `SettingsPage`, #1137).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let hydrated = host.appearance_config().is_some();
    let config = host.appearance_config().cloned().unwrap_or_default();
    let mut page = col().key(PAGE_KEY).w_full().pb(28.0);
    if let Some(error) = &host.settings_ui().appearance.save_error {
        page = page.child(banner::<H>(error, look));
    }
    // `<QuickChatSettings />` sits between the chat group and the Linux Window group.
    page = page
        .child(theme_section(host, &config, look))
        .child(chat_group(host, &config, look))
        .child(crate::quick_chat::section(host, look));
    if host.platform() == aiden_core::Platform::Linux {
        page = page.child(window_group(host, &config, look));
    }
    page = page.child(chat_width_section(host, &config, look)).child(sidebar_section(host, look));
    if let Some(current) = host.experimental_text_renderer() {
        page = page.child(experimental_text_renderer_section::<H>(current, look));
    }
    if !hydrated {
        page = page.busy(true).inert().opacity(0.72);
    }
    page
}

fn banner<H: SettingsHost + 'static>(error: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let status = p.status(aiden_ui::pal::Tone::Red);
    let line = t.small.lh(t.small.size * 1.4);
    let (title, detail) = match aiden_settings_core::settings_effects_failure_detail(error) {
        Some(d) => (
            aiden_settings_core::PARTIAL_APPLY_TITLE,
            format!("{} Aiden saved this change, but could not apply everything: {d}", copy::SAVE_FAILED),
        ),
        None => (copy::NOT_SAVED, error.to_owned()),
    };
    row()
        .key(BANNER_KEY)
        .role("alert")
        .items_start()
        .justify_between()
        .gap(12.0)
        .mb(18.0)
        .px(12.0)
        .py(10.0)
        .radius(RADII.card)
        .fill(status.surface)
        .child(
            row()
                .min_w(0.0)
                .grow(1.0)
                .items_start()
                .gap(10.0)
                .child(icon(&aiden_icons::lucide::CIRCLE_ALERT, 16.0).color(status.ink).mt(2.0).a11y_hidden())
                .child(
                    col()
                        .min_w(0.0)
                        .grow(1.0)
                        .gap(2.0)
                        .child(text(title).font(t.small_strong).color(status.ink))
                        .child(text(detail).font(line).color(status.ink).wrap()),
                ),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .child(
                    Button::new(RETRY_KEY, copy::RETRY)
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .on_press(|s: &mut H, _| retry(s))
                        .build(p, t),
                )
                .child(
                    Button::new("appearance-banner-dismiss", "Dismiss")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&aiden_icons::lucide::X)
                        .icon_only()
                        .on_press(|s: &mut H, _| {
                            s.settings_ui_mut().appearance.save_error = None;
                        })
                        .build(p, t),
                ),
        )
}

fn mode_options() -> [(AppearanceMode, &'static str, &'static rune::Icon); 3] {
    [
        (AppearanceMode::System, "System", &aiden_icons::lucide::MONITOR),
        (AppearanceMode::Light, "Light", &aiden_icons::lucide::SUN),
        (AppearanceMode::Dark, "Dark", &aiden_icons::lucide::MOON),
    ]
}

fn theme_section<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let selected = selected_preset(config);
    let label = selected.map_or(copy::CUSTOM, |id| id.preset().label);
    col()
        .key("appearance-theme-section")
        // `<section aria-labelledby>`: a region named by its heading.
        .role("region")
        .label(copy::THEME)
        .w_full()
        .child(section_heading("appearance-theme-title", copy::THEME, look))
        .child(mode_picker(host, config, look))
        .child(theme_grid(host, selected, look))
        // `.appearance-current-theme` sets no line height: 12 pt at the body's 1.5.
        .child(
            text(copy::current_theme(label))
                .key("appearance-current-theme")
                .font(t.small.lh(18.0))
                .color(p.text2)
                .mx(4.0)
                .mt(14.0),
        )
}

fn mode_picker<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let p = &look.p;
    let narrow = crate::host::is_narrow_content(host);
    let shown = shown_mode(host).unwrap_or(config.mode);
    let disabled = has_safety_issues(config);
    let values: Rc<[String]> = mode_options().iter().map(|(m, _, _)| m.as_str().to_owned()).collect();
    let select: SelectValue<H> = Rc::new(|s: &mut H, value: &str, _tx: &mut Tx| {
        if let Some(mode) = AppearanceMode::parse(value) {
            change_mode(s, mode);
        }
    });
    let mut group = row()
        .key(MODE_GROUP_KEY)
        .role("radiogroup")
        .label(copy::THEME_MODE)
        .w_full()
        .equal_columns(3)
        .gap(12.0)
        .mb(18.0)
        .focus_group();
    for (i, (mode, label, glyph)) in mode_options().into_iter().enumerate() {
        let checked = mode == shown;
        let ink = choice_ink(p, checked);
        let mut label_row =
            row().items_center().gap(5.0).mt(8.0).px(8.0).py(3.0).radius(RADII.control).fill(if checked {
                p.list_selection
            } else {
                aiden_ui::pal::CLEAR
            });
        if !narrow {
            label_row = label_row.child(icon(glyph, 14.0).color(ink));
        }
        let label_row = label_row.child(text(label).font(look.t.small_strong.lh(18.0)).color(ink));
        let sel = select.clone();
        let value = mode.as_str().to_owned();
        let mut option = col()
            .key(option_key(MODE_GROUP_KEY, mode.as_str()))
            .role("radio")
            .label(label)
            .checked(checked)
            .focus_selected(checked)
            .focusable(true)
            .min_w(0.0)
            .items_center()
            .radius(13.0)
            .focus_default(p)
            .child(mode_preview(mode, config, look))
            .child(label_row);
        if disabled {
            option = option.disabled(true);
        } else {
            option = option.on_press(move |s: &mut H, tx: &mut Tx| sel(s, &value, tx)).on_key(roving(
                MODE_GROUP_KEY,
                values.clone(),
                i,
                select.clone(),
            ));
        }
        group = group.child(option);
    }
    group
}

/// The three colours a mode preview draws for one variant in one scheme.
#[derive(Clone, Copy, Debug, PartialEq)]
struct PreviewInks {
    /// `--surface-popover`.
    bg: Color,
    /// `--theme-sidebar`.
    sidebar: Color,
    /// `--text-tertiary`.
    muted: Color,
}

impl PreviewInks {
    fn resolve(variant: &ThemeVariant, scheme: Scheme) -> Self {
        let tokens = resolve_theme_tokens(variant, scheme, false);
        Self {
            bg: to_color(tokens.rgba("--surface-popover")),
            sidebar: to_color(tokens.rgba("--theme-sidebar")),
            muted: to_color(tokens.rgba("--text-tertiary")),
        }
    }
}

/// Variants whose preview colours are kept: the light and dark variant of the config shown, plus
/// one edit in flight for each.
const PREVIEW_INKS_CAPACITY: usize = 4;

thread_local! {
    /// Most recently used first; keyed on the whole variant (compared in full) and the scheme.
    static PREVIEW_INKS: RefCell<Vec<(Scheme, ThemeVariant, PreviewInks)>> = const { RefCell::new(Vec::new()) };
}

/// Window-rest hook: drops the cached preview colours (the page is rebuilt on the next visit).
fn rest_preview_inks() {
    PREVIEW_INKS
        .try_with(|cache| {
            if let Ok(mut cache) = cache.try_borrow_mut() {
                cache.clear();
                cache.shrink_to_fit();
            }
        })
        .ok();
}

/// [`PreviewInks::resolve`], resolved once per variant and scheme on this thread: the mode cards
/// rebuild every frame the page is shown, and resolving a theme runs the whole contrast solver.
fn preview_inks(variant: &ThemeVariant, scheme: Scheme) -> PreviewInks {
    PREVIEW_INKS
        .try_with(|cache| {
            let Ok(mut cache) = cache.try_borrow_mut() else { return PreviewInks::resolve(variant, scheme) };
            if let Some((_, _, inks)) = cache.iter().find(|(s, v, _)| *s == scheme && v == variant) {
                return *inks;
            }
            let inks = PreviewInks::resolve(variant, scheme);
            cache.truncate(PREVIEW_INKS_CAPACITY - 1);
            cache.insert(0, (scheme, variant.clone(), inks));
            rune::register_thread_rest_hook(rest_preview_inks);
            inks
        })
        .unwrap_or_else(|_| PreviewInks::resolve(variant, scheme))
}

/// `ThemeModePreview`: System shows a light and a dark half.
fn mode_preview(mode: AppearanceMode, config: &AppearanceConfig, look: &Look) -> El {
    let schemes: &[Scheme] = match mode {
        AppearanceMode::System => &[Scheme::Light, Scheme::Dark],
        AppearanceMode::Light => &[Scheme::Light],
        AppearanceMode::Dark => &[Scheme::Dark],
    };
    let mut preview = row().w_full().aspect_ratio(1.52).radius(RADII.control).clip_rounded(RADII.control);
    for scheme in schemes {
        let variant = match scheme {
            Scheme::Light => &config.light,
            Scheme::Dark => &config.dark,
        };
        let PreviewInks { bg, sidebar, muted } = preview_inks(variant, *scheme);
        let bar = |frac: f32| el().h(4.0).w_frac(frac).radius(99.0).fill(muted);
        // Scene geometry (`styles.css:2231-2237`). CSS insets are percentages of the scene, and
        // the content's `padding: 13% 10%` is a percentage of the scene's WIDTH on both axes.
        // Rune sizes children as fractions of their parent only, so: the absolutely placed
        // toolbar sits in a pinned full-scene overlay (out of flow, as in CSS), the sidebar and
        // content start below a 29 % spacer, and the padding is re-expressed against the
        // content box: horizontally 10 % of W over the content's 54 % of W, vertically 13 % of W
        // over its 71 % of the scene height H (W/H is 1.52, or 0.76 for each System half).
        let scene_aspect = 1.52 / schemes.len() as f32;
        let pad_x = 0.10 / 0.54;
        let pad_y = 0.13 * scene_aspect / 0.71;
        let toolbar = col()
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .child(el().h_frac(0.13).w_full())
            .child(row().w_full().child(el().w_frac(0.08)).child(el().h(5.0).w_frac(0.38).radius(99.0).fill(muted)));
        let content = row()
            .w_frac(0.54)
            .h_full()
            .corners([0.0, 8.0, 0.0, 0.0])
            .fill(bg)
            .child(el().w_frac(pad_x))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .h_full()
                    .child(el().h_frac(pad_y).w_full())
                    .child(col().w_full().gap(7.0).child(bar(0.62)).child(bar(0.90)).child(bar(0.74))),
            )
            .child(el().w_frac(pad_x));
        let scene = col()
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .fill(bg)
            .child(el().h_frac(0.29).w_full())
            .child(
                row()
                    .grow(1.0)
                    .w_full()
                    .child(el().w_frac(0.08))
                    .child(el().w_frac(0.30).h_full().corners([8.0, 0.0, 0.0, 0.0]).fill(sidebar))
                    .child(content),
            )
            .child(toolbar);
        preview = preview.child(scene);
    }
    crate::widgets::shadowed_clip(preview, RADII.control, &look.p, look.p.elevation.control).a11y_hidden()
}

fn theme_grid<H: SettingsHost + 'static>(host: &H, selected: Option<PresetId>, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let scheme = tile_scheme(host);
    let values: Rc<[String]> = PRESETS.iter().map(|preset| preset.id.as_str().to_owned()).collect();
    let select: SelectValue<H> = Rc::new(|s: &mut H, value: &str, _tx: &mut Tx| {
        if let Some(id) = PresetId::parse(value) {
            change_theme(s, id);
        }
    });
    let focus_index = selected.and_then(|id| PRESETS.iter().position(|preset| preset.id == id)).unwrap_or(0);
    let cols = if crate::host::is_narrow_content(host) { 2 } else { 5 };
    let mut rows = col().key(THEME_GROUP_KEY).role("radiogroup").label(copy::THEMES).w_full().gap(16.0).focus_group();
    for (row_index, presets) in PRESETS.chunks(cols).enumerate() {
        let mut line = row().w_full().equal_columns(cols).gap(10.0);
        for (j, preset) in presets.iter().enumerate() {
            let index = row_index * cols + j;
            let checked = selected == Some(preset.id);
            let palette = preset.palette(scheme);
            let mut swatch = el()
                .key(tile_swatch_key(preset.id, scheme))
                .w_full()
                .aspect_ratio(1.52)
                .radius(RADII.control)
                .fill(hex_color(palette.canvas))
                .items_center()
                .justify_center()
                .child(
                    text("Aa")
                        .font(rune::TextStyle {
                            size: 30.0,
                            weight: 500.0,
                            line_height: 0.0,
                            tracking: -0.02 * 30.0,
                            ..t.regular
                        })
                        .color(hex_color(palette.foreground)),
                )
                .child(with_shadows(
                    el().pin(None, None, Some(8.0), Some(8.0))
                        .size(11.0, 11.0)
                        .radius(RADII.pill)
                        .fill(hex_color(palette.accent)),
                    p,
                    &ACCENT_DOT_SHADOW,
                ));
            swatch = p.apply_shadows(swatch, p.elevation.control);
            if checked {
                let check = el()
                    .pin(None, Some(-7.0), Some(-7.0), None)
                    .size(21.0, 21.0)
                    .radius(RADII.pill)
                    .fill(p.popover)
                    .items_center()
                    .justify_center()
                    .box_shadow(rune::Shadow {
                        x: 0.0,
                        y: 0.0,
                        blur: 0.0,
                        spread: 1.0,
                        color: p.separator,
                        inset: false,
                    })
                    .child(icon(&aiden_icons::lucide::CHECK, 11.0).color(p.accent));
                swatch = swatch.child(p.apply_shadows(check, p.elevation.control));
            }
            // `.appearance-tile-label`: 12 pt at the body's 1.5 line height.
            let label = text(preset.label)
                .font(t.small_strong.lh(18.0))
                .color(choice_ink(p, checked))
                .px(9.0)
                .py(3.0)
                .radius(RADII.control)
                .fill(if checked { p.list_selection } else { aiden_ui::pal::CLEAR });
            let sel = select.clone();
            let value = preset.id.as_str().to_owned();
            line = line.child(
                col()
                    .key(option_key(THEME_GROUP_KEY, preset.id.as_str()))
                    .role("radio")
                    .label(preset.label)
                    .checked(checked)
                    .focus_selected(index == focus_index)
                    .focusable(true)
                    .min_w(0.0)
                    .items_center()
                    .gap(7.0)
                    .radius(14.0)
                    .focus_offset(p, 3.0)
                    .child(swatch.a11y_hidden())
                    .child(label)
                    .on_press(move |s: &mut H, tx: &mut Tx| sel(s, &value, tx))
                    .on_key(roving(THEME_GROUP_KEY, values.clone(), index, select.clone())),
            );
        }
        rows = rows.child(line);
    }
    rows
}

/// `0 0 0 1.5px rgb(255 255 255 / .55), 0 1px 3px rgb(0 0 0 / .3)` (`styles.css:2306`).
const ACCENT_DOT_SHADOW: [aiden_theme::ShadowSpec; 2] = [
    aiden_theme::ShadowSpec {
        x: 0.0,
        y: 0.0,
        blur: 0.0,
        spread: 1.5,
        color: aiden_theme::Rgba::new(255, 255, 255, 0.55),
        inset: false,
    },
    aiden_theme::ShadowSpec {
        x: 0.0,
        y: 1.0,
        blur: 3.0,
        spread: 0.0,
        color: aiden_theme::Rgba::new(0, 0, 0, 0.3),
        inset: false,
    },
];

/// `showsBotToolActivity(config.showToolActivity, bots)`.
pub fn shows_tool_activity(host: &dyn SettingsHost, config: &AppearanceConfig) -> bool {
    config.show_tool_activity.unwrap_or_else(|| host.bots_detailed_activity())
}

fn chat_group<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let p = &look.p;
    let open = host.settings_ui().open_select;
    let tool_activity = shows_tool_activity(host, config);
    let mut rows = vec![
        select_field(
            host,
            OpenSelect::WorkDetails,
            (WORK_DETAILS_KEY, copy::WORK_DETAILS, copy::WORK_DETAILS_DESCRIPTION),
            config.work_details.label(),
            open,
            look,
        ),
        select_field(
            host,
            OpenSelect::CollapseTiming,
            (COLLAPSE_KEY, copy::COLLAPSE, copy::COLLAPSE_DESCRIPTION),
            config.work_details_collapse_timing.label(),
            open,
            look,
        ),
        crate::widgets::field(
            "appearance-tool-activity-row",
            copy::TOOL_ACTIVITY,
            Some(copy::TOOL_ACTIVITY_DESCRIPTION),
            controls::switch(
                TOOL_ACTIVITY_KEY,
                copy::TOOL_ACTIVITY,
                tool_activity,
                move |s: &mut H| update(s, |c| c.show_tool_activity = Some(!tool_activity)),
                p,
            ),
            FieldLayout::Trailing,
            look,
        ),
    ];
    if let Some(link_pref) = host.browser_link_opening() {
        let desc = if host.platform() == aiden_core::Platform::MacOs {
            copy::LINKS_DESCRIPTION_MAC
        } else {
            copy::LINKS_DESCRIPTION_OTHER
        };
        rows.push(select_field(
            host,
            OpenSelect::BrowserLinkOpening,
            (BROWSER_LINK_OPENING_KEY, copy::LINKS_EMBEDDED, desc),
            browser_link_opening_label(link_pref),
            open,
            look,
        ));
    }
    rows.extend([
        select_field(
            host,
            OpenSelect::BusySend,
            (BUSY_SEND_KEY, copy::BUSY_SEND, copy::BUSY_SEND_DESCRIPTION),
            config.busy_send_behavior.label(),
            open,
            look,
        ),
        crate::widgets::field(
            "appearance-context-usage-row",
            copy::CONTEXT_USAGE,
            Some(copy::CONTEXT_USAGE_DESCRIPTION),
            controls::switch(
                CONTEXT_USAGE_KEY,
                copy::CONTEXT_USAGE,
                config.show_composer_context_usage,
                |s: &mut H| update(s, |c| c.show_composer_context_usage = !c.show_composer_context_usage),
                p,
            ),
            FieldLayout::Trailing,
            look,
        ),
        select_field(
            host,
            OpenSelect::InlineVisuals,
            (INLINE_VISUALS_KEY, copy::INLINE_VISUALS, copy::INLINE_VISUALS_DESCRIPTION),
            inline_visuals_label(config.inline_visuals),
            open,
            look,
        ),
    ]);
    crate::widgets::settings_group("appearance-chat", copy::CHAT, None, rows, look)
}

fn browser_link_opening_label(value: &str) -> &'static str {
    match value {
        "browser" => "Aiden browser",
        "external" => "System browser",
        _ => "Ask each time",
    }
}

const fn inline_visuals_label(mode: InlineVisuals) -> &'static str {
    match mode {
        InlineVisuals::Automatic => "Automatic",
        InlineVisuals::OnRequest => "On request",
        InlineVisuals::Off => "Off",
    }
}

/// Whether the "Use system title bar" switch is checked (`usesSystemTitleBar` in
/// `appearance-settings.tsx`): `"auto"` follows what this window resolved to.
fn uses_system_title_bar(preference: LinuxTitleBar, current_system: bool) -> bool {
    match preference {
        LinuxTitleBar::Auto => current_system,
        LinuxTitleBar::System => true,
        LinuxTitleBar::Aiden => false,
    }
}

fn system_title_bar_description(preference: LinuxTitleBar, current_system: bool) -> String {
    if uses_system_title_bar(preference, current_system) == current_system {
        copy::USE_SYSTEM_TITLE_BAR_DESCRIPTION.to_owned()
    } else {
        format!("{} {}", copy::USE_SYSTEM_TITLE_BAR_DESCRIPTION, copy::RESTART_HINT)
    }
}

fn window_group<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let p = &look.p;
    let current_system = host.uses_system_title_bar_chrome();
    let checked = uses_system_title_bar(config.linux_title_bar, current_system);
    let description = system_title_bar_description(config.linux_title_bar, current_system);
    crate::widgets::settings_group(
        WINDOW_GROUP_KEY,
        copy::WINDOW,
        None,
        vec![crate::widgets::field(
            "appearance-system-title-bar-row",
            copy::USE_SYSTEM_TITLE_BAR,
            Some(description.as_str()),
            controls::switch(
                SYSTEM_TITLE_BAR_KEY,
                copy::USE_SYSTEM_TITLE_BAR,
                checked,
                move |s: &mut H| {
                    let next = if checked { LinuxTitleBar::Aiden } else { LinuxTitleBar::System };
                    update(s, |c| c.linux_title_bar = next);
                },
                p,
            ),
            FieldLayout::Trailing,
            look,
        )],
        look,
    )
}

/// One select's options: `(stored value, label)`.
fn select_options(which: OpenSelect) -> Vec<(&'static str, &'static str)> {
    match which {
        OpenSelect::WorkDetails => WorkDetails::ALL.iter().map(|v| (v.as_str(), v.label())).collect(),
        OpenSelect::CollapseTiming => CollapseTiming::ALL.iter().map(|v| (v.as_str(), v.label())).collect(),
        OpenSelect::BrowserLinkOpening => {
            vec![("ask", "Ask each time"), ("browser", "Aiden browser"), ("external", "System browser")]
        }
        OpenSelect::BusySend => BusySend::ALL.iter().map(|v| (v.as_str(), v.label())).collect(),
        OpenSelect::InlineVisuals => {
            InlineVisuals::ALL.iter().map(|v| (v.as_str(), inline_visuals_label(*v))).collect()
        }
        OpenSelect::QuickChatDefaultPersistence => crate::quick_chat::persistence_options(),
    }
}

fn select_key(which: OpenSelect) -> &'static str {
    match which {
        OpenSelect::WorkDetails => WORK_DETAILS_KEY,
        OpenSelect::CollapseTiming => COLLAPSE_KEY,
        OpenSelect::BrowserLinkOpening => BROWSER_LINK_OPENING_KEY,
        OpenSelect::BusySend => BUSY_SEND_KEY,
        OpenSelect::InlineVisuals => INLINE_VISUALS_KEY,
        OpenSelect::QuickChatDefaultPersistence => crate::quick_chat::MODE_KEY,
    }
}

/// Applies a select's choice.
pub fn choose<H: SettingsHost>(host: &mut H, which: OpenSelect, value: &str) {
    host.settings_ui_mut().open_select = None;
    host.settings_ui_mut().select_highlight = None;
    match which {
        OpenSelect::WorkDetails => {
            if let Some(v) = WorkDetails::parse(value) {
                update(host, |c| c.work_details = v);
            }
        }
        OpenSelect::CollapseTiming => {
            if let Some(v) = CollapseTiming::parse(value) {
                update(host, |c| c.work_details_collapse_timing = v);
            }
        }
        OpenSelect::BrowserLinkOpening => {
            if let Err(err) = host.set_browser_link_opening(value) {
                let msg = if err.trim().is_empty() { "Couldn't save this setting.".to_owned() } else { err };
                host.toast_error(&msg, None);
            }
        }
        OpenSelect::BusySend => {
            if let Some(v) = BusySend::parse(value) {
                update(host, |c| c.busy_send_behavior = v);
            }
        }
        OpenSelect::InlineVisuals => {
            if let Some(v) = InlineVisuals::parse(value) {
                update(host, |c| c.inline_visuals = v);
            }
        }
        OpenSelect::QuickChatDefaultPersistence => {
            crate::quick_chat::save_default_persistence(host, value);
        }
    }
}

/// The key of the marker that scrolls to the Links row, while Settings is open at the `links`
/// anchor and the row is mounted. Each request has its own key, so a new jump scrolls again.
pub(crate) fn links_anchor_key(host: &dyn SettingsHost) -> Option<String> {
    let ui = host.settings_ui();
    let request = (ui.section == aiden_settings_core::SettingsSection::Links).then_some(ui.anchor).flatten()?;
    host.browser_link_opening().is_some().then(|| format!("appearance-links-anchor-{request}"))
}

fn select_field<H: SettingsHost + 'static>(
    host: &H,
    which: OpenSelect,
    (key, label, description): (&'static str, &'static str, &'static str),
    value: &str,
    open: Option<OpenSelect>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let is_open = open == Some(which);
    let trigger = select_trigger(
        key,
        label,
        value,
        is_open,
        (SelectSize::Small, false),
        move |s: &mut H| {
            let ui = s.settings_ui_mut();
            ui.open_select = if ui.open_select == Some(which) { None } else { Some(which) };
            ui.select_highlight = None;
        },
        p,
        t,
    );
    // `SelectTrigger` is `w-full`: it fills the field's control column; Inline visuals' trigger
    // is `w-44 max-w-full` (176 px) at the column's end, and the links row wraps its own in a
    // `<div>`, which is as wide as the value (links-settings.tsx:79).
    let trigger = match which {
        OpenSelect::InlineVisuals => trigger.w(176.0).min_w(0.0).shrink(),
        OpenSelect::BrowserLinkOpening => trigger,
        _ => trigger.w_full(),
    };
    let mut control = row().w_full().justify_end().child(trigger);
    if which == OpenSelect::BrowserLinkOpening {
        let reduced = look.m.reduced;
        control = control.children(links_anchor_key(host).map(|anchor_key| {
            el().key(anchor_key).size(0.0, 0.0).a11y_hidden().on_mount(move |_: &mut H, tx: &mut Tx| {
                aiden_ui::scroll_into_view::glide_into_view(tx, BROWSER_LINK_OPENING_KEY, reduced);
            })
        }));
    }
    if is_open {
        let entries: Vec<MenuEntry> = select_options(which)
            .into_iter()
            .map(|(id, text)| MenuEntry::Option { item: MenuItem::new(id, text), checked: text == value })
            .collect();
        control = control.child(menu(
            &format!("{key}-menu"),
            key,
            &entries,
            host.settings_ui().select_highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
                    choose(s, which, id);
                    tx.focus(select_key(which), true);
                }),
                highlight: Rc::new(|s: &mut H, row: Option<usize>| s.settings_ui_mut().select_highlight = row),
                dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                    s.settings_ui_mut().open_select = None;
                    s.settings_ui_mut().select_highlight = None;
                }),
            },
            &look.m,
            p,
            t,
        ));
    }
    let narrow = crate::host::is_narrow_content(host);
    crate::widgets::field_responsive(
        &format!("{key}-row"),
        label,
        Some(description),
        control,
        FieldLayout::Split,
        narrow,
        look,
    )
}

fn width_column(width: ChatWidth) -> f32 {
    match width {
        ChatWidth::Narrow => 0.44,
        ChatWidth::Default => 0.58,
        ChatWidth::Wide => 0.74,
        ChatWidth::Full => 1.0,
    }
}

/// The `.appearance-width-preview` / `.appearance-sidebar-preview` card geometry. CSS padding
/// percentages resolve against a WIDTH (the card's for the card's padding, the card's content
/// width for the column's), while Rune sizes a child only as a fraction of its parent, so each
/// percentage is re-expressed against the box it lands in. `card_pad` is the card's
/// `[top, side]` padding, `column` the column's width over the card's content width, and the
/// column's own padding is `10% 9%` of that content width.
struct PreviewGeometry {
    card_pad: [f32; 2],
    leading_only: bool,
    column: f32,
}

impl PreviewGeometry {
    /// The card's content: top padding, then the side padding(s) around the column row, whose
    /// column holds `items` inside its own `10% 9%` padding.
    fn frame(&self, column_fill: rune::Color, gap: f32, items: Vec<El>) -> impl FnOnce(El) -> El {
        let [top, side] = self.card_pad;
        // Card height is W / 1.52; its content width Wi = W (1 − side·k), k = 1 (sidebar,
        // leading pad only) or 2 (width picker, both sides).
        let sides = if self.leading_only { 1.0 } else { 2.0 };
        let inner_w = 1.0 - side * sides;
        let top_frac = top * 1.52;
        let column_h = 1.0 / 1.52 - top;
        let col_pad_x = 0.09 / self.column;
        let col_pad_top = 0.10 * inner_w / column_h;
        let mut stack = col().w_full().gap(gap);
        for item in items {
            stack = stack.child(item);
        }
        let column = row()
            .w_frac(self.column)
            .h_full()
            .corners([7.0, 7.0, 0.0, 0.0])
            .fill(column_fill)
            .child(el().w_frac(col_pad_x))
            .child(col().grow(1.0).min_w(0.0).h_full().child(el().h_frac(col_pad_top).w_full()).child(stack))
            .child(el().w_frac(col_pad_x));
        let mut body = row().grow(1.0).w_full().child(el().w_frac(side));
        let middle = row().grow(1.0).min_w(0.0).h_full();
        if self.leading_only {
            body = body.child(middle.justify_start().child(column));
        } else {
            body = body.child(middle.justify_center().child(column)).child(el().w_frac(side));
        }
        move |frame: El| frame.child(el().h_frac(top_frac).w_full()).child(body)
    }
}

/// A choice card of the width and sidebar pickers (`.appearance-width-option`).
#[allow(clippy::too_many_arguments, reason = "one card's parts")]
fn choice_card<H: SettingsHost + 'static>(
    group: &str,
    value: &str,
    label: &str,
    chip: Option<&str>,
    checked: bool,
    preview: El,
    index: usize,
    values: Rc<[String]>,
    select: SelectValue<H>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let sel = select.clone();
    let v = value.to_owned();
    // `aria-label={`${label} (Beta)`}` on a Beta card; the visible label stays the plain one.
    let name = chip.map_or_else(|| label.to_owned(), |chip| format!("{label} ({chip})"));
    let mut caption = rune::row()
        .items_center()
        .gap(5.0)
        .px(9.0)
        .py(3.0)
        .radius(RADII.control)
        .fill(if checked { p.list_selection } else { aiden_ui::pal::CLEAR })
        .child(text(label.to_owned()).font(t.small_strong.lh(18.0)).color(choice_ink(p, checked)));
    if let Some(chip) = chip {
        // `.appearance-sidebar-beta`: `padding: 0 5px; border-radius: 99px; surface-control; text-tertiary; text-mini`.
        caption = caption.child(text(chip.to_owned()).font(t.mini).color(p.text3).px(5.0).radius(99.0).fill(p.control));
    }
    col()
        .key(option_key(group, value))
        .role("radio")
        .label(name)
        .checked(checked)
        .focus_selected(checked)
        .focusable(true)
        .min_w(0.0)
        .items_center()
        .gap(7.0)
        .radius(13.0)
        .focus_offset(p, 3.0)
        .child(preview.a11y_hidden())
        .child(caption)
        .on_press(move |s: &mut H, tx: &mut Tx| sel(s, &v, tx))
        .on_key(roving(group, values, index, select))
}

/// The chat-width / sidebar preview card (`overflow-hidden` with the control elevation) around
/// `inner`, the card's own row.
fn preview_frame(p: &Pal, look: &Look, inner: impl FnOnce(El) -> El) -> El {
    let frame = col().w_full().aspect_ratio(1.52).radius(RADII.control).clip_rounded(RADII.control).fill(p.popover);
    crate::widgets::shadowed_clip(inner(frame), RADII.control, &look.p, look.p.elevation.control)
}

fn chat_width_section<H: SettingsHost + 'static>(host: &H, config: &AppearanceConfig, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let narrow = crate::host::is_narrow_content(host);
    let values: Rc<[String]> = ChatWidth::ALL.iter().map(|w| w.as_str().to_owned()).collect();
    let select: SelectValue<H> = Rc::new(|s: &mut H, value: &str, _tx: &mut Tx| {
        if let Some(width) = ChatWidth::parse(value) {
            change_chat_width(s, width);
        }
    });
    let muted = p.text3.alpha(p.text3.a * 0.55);
    let bar = |frac: f32| el().h(4.0).w_frac(frac).radius(99.0).fill(muted);
    let card_for = |i: usize, width: &ChatWidth| {
        // `.appearance-width-preview`: `padding: 12% 8% 0`, column 44–100 % of the content box.
        let geometry = PreviewGeometry { card_pad: [0.12, 0.08], leading_only: false, column: width_column(*width) };
        let preview =
            preview_frame(p, look, geometry.frame(p.list_selection, 6.0, vec![bar(0.70), bar(1.0), bar(0.84)]));
        choice_card::<H>(
            WIDTH_GROUP_KEY,
            width.as_str(),
            width.label(),
            None,
            config.chat_width == *width,
            preview,
            i,
            values.clone(),
            select.clone(),
            look,
        )
    };
    let group = if narrow {
        let mut stacked =
            col().key(WIDTH_GROUP_KEY).role("radiogroup").label(copy::CHAT_WIDTH).w_full().gap(10.0).focus_group();
        for (ri, chunk) in ChatWidth::ALL.chunks(2).enumerate() {
            let mut r = row().w_full().equal_columns(2).gap(10.0);
            for (j, width) in chunk.iter().enumerate() {
                r = r.child(card_for(ri * 2 + j, width));
            }
            stacked = stacked.child(r);
        }
        stacked
    } else {
        let mut one_row = row()
            .key(WIDTH_GROUP_KEY)
            .role("radiogroup")
            .label(copy::CHAT_WIDTH)
            .w_full()
            .equal_columns(4)
            .gap(10.0)
            .focus_group();
        for (i, width) in ChatWidth::ALL.iter().enumerate() {
            one_row = one_row.child(card_for(i, width));
        }
        one_row
    };
    // `.appearance-layout-section { margin-top: 32 }` collapses with the Chat group's
    // `mb-7` (28): the box gap is max(28, 32) = 32, so only 4 more here.
    col()
        .key("appearance-chat-width-section")
        // `<section aria-labelledby>`: a region named by its heading.
        .role("region")
        .label(copy::CHAT_WIDTH)
        .w_full()
        .mt(4.0)
        .child(section_heading("appearance-chat-width-title", copy::CHAT_WIDTH, look).mb(4.0))
        .child(text(copy::CHAT_WIDTH_DESCRIPTION).font(t.small.lh(t.small.size * 1.5)).color(p.text2).mx(4.0).mb(12.0))
        .child(group)
}

/// `oklch(from var(--support-warning) max(l, 0.8) max(c, 0.15) h / 0.8)`: light schemes darken the
/// tone for text, so the waiting bar lifts it back to an amber (settings.css:606).
fn waiting_amber(tone: rune::Color) -> rune::Color {
    let [l, a, b, _] = tone.to_oklab();
    rune::oklcha(l.max(0.8), a.hypot(b).max(0.15), b.atan2(a).to_degrees(), 0.8)
}

/// The v0.1 sidebar views (Inbox is not in v0.1).
pub const SIDEBAR_VIEWS: [(SidebarView, &str); 2] =
    [(SidebarView::Projects, copy::BY_WORKSPACE), (SidebarView::Recent, copy::RECENT_ONLY)];
/// The v0.2 sidebar views (adds Inbox (Beta)).
pub const SIDEBAR_VIEWS_V02: [(SidebarView, &str); 3] = [
    (SidebarView::Projects, copy::BY_WORKSPACE),
    (SidebarView::Recent, copy::RECENT_ONLY),
    (SidebarView::Inbox, copy::INBOX_BETA),
];

fn sidebar_section<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let current = host.sidebar_view();
    let offered: &[(SidebarView, &str)] =
        if host.sidebar_inbox_enabled() { &SIDEBAR_VIEWS_V02 } else { &SIDEBAR_VIEWS };
    let values: Rc<[String]> = offered.iter().map(|(v, _)| v.as_str().to_owned()).collect();
    let select: SelectValue<H> = Rc::new(|s: &mut H, value: &str, _tx: &mut Tx| {
        if let Some((view, _)) = SIDEBAR_VIEWS_V02.iter().find(|(v, _)| v.as_str() == value) {
            s.set_sidebar_view(*view);
        }
    });
    let label_ink = p.text4.alpha(p.text4.a * 0.7);
    let row_ink = p.text3.alpha(p.text3.a * 0.55);
    let group_label =
        |first: bool| el().h(3.0).w_frac(0.46).radius(99.0).fill(label_ink).mt(if first { 0.0 } else { 2.0 });
    let item = |frac: f32| el().h(4.0).w_frac(frac).radius(99.0).fill(row_ink);
    let mut group = row()
        .key(SIDEBAR_GROUP_KEY)
        .role("radiogroup")
        .label(copy::SIDEBAR)
        .w_full()
        .equal_columns(3)
        .gap(10.0)
        .focus_group();
    for (i, (view, label)) in offered.iter().enumerate() {
        // `.appearance-sidebar-preview`: `padding: 10% 0 0 10%`, column 46 % of the content box.
        // Projects rows are all `data-indent` (12 % in, 76 % wide, which outranks the even-row
        // 72 %); Recent rows alternate 88 % and 72 %.
        let indented = || row().w_full().child(el().w_frac(0.12)).child(item(0.76));
        let items: Vec<El> = match view {
            SidebarView::Projects => {
                vec![group_label(true), indented(), indented(), group_label(false), indented()]
            }
            // `<b/> <i data-waiting/> <b/> <i/> <i/>`: a section led by the waiting row, tinted
            // amber ([`waiting_amber`], 7 tall, 112 % wide from -6 %), then a quieter one.
            // `i:nth-of-type(even)` counts the waiting bar, so the first plain row is the even one.
            SidebarView::Inbox => vec![
                group_label(true),
                row()
                    .w_full()
                    .justify_center()
                    .child(el().h(7.0).w_frac(1.12).radius(99.0).fill(waiting_amber(p.support[2].fill))),
                group_label(false),
                item(0.72),
                item(0.88),
            ],
            SidebarView::Recent => vec![item(0.88), item(0.72), item(0.88), item(0.72), item(0.88)],
        };
        let geometry = PreviewGeometry { card_pad: [0.10, 0.10], leading_only: true, column: 0.46 };
        let preview = preview_frame(p, look, geometry.frame(p.list_selection, 5.0, items));
        group = group.child(choice_card::<H>(
            SIDEBAR_GROUP_KEY,
            view.as_str(),
            if *view == SidebarView::Inbox { copy::INBOX } else { label },
            (*view == SidebarView::Inbox).then_some(copy::BETA),
            current == *view,
            preview,
            i,
            values.clone(),
            select.clone(),
            look,
        ));
    }
    col()
        .key("appearance-sidebar-section")
        // `<section aria-labelledby>`: a region named by its heading.
        .role("region")
        .label(copy::SIDEBAR)
        .w_full()
        .mt(32.0)
        .child(section_heading("appearance-sidebar-title", copy::SIDEBAR, look).mb(4.0))
        .child(
            text(copy::SIDEBAR_DESCRIPTION).font(t.small.lh(t.small.size * 1.5)).color(p.text2).mx(4.0).mb(12.0).wrap(),
        )
        .child(group)
        .children(dock_badge_setting(host, current, look))
}

/// Key of the Inbox Dock badge switch (`InboxDockBadgeSetting`).
pub const DOCK_BADGE_KEY: &str = "appearance-sidebar-badge-switch";

/// `InboxDockBadgeSetting`: under the view cards while Inbox is the view, on platforms whose app
/// icon takes a count (`badgeCount`: macOS and Linux).
fn dock_badge_setting<H: SettingsHost + 'static>(host: &H, view: SidebarView, look: &Look) -> Option<El> {
    let platform = crate::host::platform(host);
    let badge_count = matches!(platform, aiden_core::Platform::MacOs | aiden_core::Platform::Linux);
    if view != SidebarView::Inbox || !badge_count {
        return None;
    }
    let label = if platform == aiden_core::Platform::MacOs { copy::DOCK_BADGE_DARWIN } else { copy::DOCK_BADGE_OTHER };
    let enabled = host.inbox_dock_badge();
    let description = copy::dock_badge_description(crate::host::computer_noun(host));
    let row = crate::widgets::field(
        "appearance-sidebar-badge-row",
        label,
        Some(&description),
        controls::switch(DOCK_BADGE_KEY, label, enabled, move |s: &mut H| s.set_inbox_dock_badge(!enabled), &look.p),
        FieldLayout::Trailing,
        look,
    );
    // `FieldSet className="appearance-sidebar-badge mt-3 mb-0"`.
    Some(crate::widgets::settings_group("appearance-sidebar-badge", "", None, vec![row], look).mt(12.0).mb(0.0))
}

/// Optional dev/experimental Windfoil text renderer selector (`W5B-4`).
///
/// Rendered only when `host.experimental_text_renderer()` returns `Some(_)` (opted in via
/// `AIDEN_DEV_TEXT_RENDERER=1` or `AIDEN_EXPERIMENTAL_TEXT_RENDERER`). Hidden by default so
/// production UI, copy parity, and goldens remain unchanged.
fn experimental_text_renderer_section<H: SettingsHost + 'static>(
    current: aiden_ui::platform::TextRendererPref,
    look: &Look,
) -> El {
    use aiden_ui::platform::TextRendererPref;
    let (p, t) = (&look.p, &look.t);
    let values: Rc<[String]> = TextRendererPref::ALL.iter().map(|v| v.as_str().to_owned()).collect();
    let select: SelectValue<H> = Rc::new(|s: &mut H, value: &str, _tx: &mut Tx| {
        if let Some(pref) = TextRendererPref::parse(value) {
            s.set_experimental_text_renderer(pref);
        }
    });
    let mut group = row()
        .key(TEXT_RENDERER_GROUP_KEY)
        .role("radiogroup")
        .label("Experimental text renderer")
        .w_full()
        .gap(8.0)
        .focus_group();
    for (i, pref) in TextRendererPref::ALL.into_iter().enumerate() {
        let checked = pref == current;
        let ink = choice_ink(p, checked);
        let sel = select.clone();
        let value = pref.as_str().to_owned();
        let option = row()
            .key(option_key(TEXT_RENDERER_GROUP_KEY, pref.as_str()))
            .role("radio")
            .label(pref.label())
            .checked(checked)
            .focus_selected(checked)
            .focusable(true)
            .items_center()
            .px(10.0)
            .py(6.0)
            .radius(RADII.control)
            .fill(if checked { p.list_selection } else { p.control })
            .hover_fill(if checked { p.list_selection } else { p.control_hover })
            .focus_default(p)
            .child(text(pref.label()).font(t.small_strong).color(ink))
            .on_press(move |s: &mut H, tx: &mut Tx| sel(s, &value, tx))
            .on_key(roving(TEXT_RENDERER_GROUP_KEY, values.clone(), i, select.clone()));
        group = group.child(option);
    }
    let row_el = crate::widgets::field(
        "appearance-experimental-text-renderer-row",
        "Text renderer (experimental)",
        Some("Opt-in Windfoil text rasterizer for local dev testing; Default keeps platform rendering."),
        group,
        FieldLayout::Vertical,
        look,
    );
    crate::widgets::settings_group("appearance-experimental-group", "Experimental", None, vec![row_el], look).mt(24.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cached_len() -> usize {
        PREVIEW_INKS.with(|cache| cache.borrow().len())
    }

    #[test]
    fn preview_inks_match_a_fresh_resolve_for_every_preset_and_stay_bounded() {
        for _round in 0..2 {
            for preset in PRESETS {
                for scheme in [Scheme::Light, Scheme::Dark] {
                    let variant = preset_variant(preset.id, scheme);
                    assert_eq!(
                        preview_inks(&variant, scheme),
                        PreviewInks::resolve(&variant, scheme),
                        "{}",
                        preset.label
                    );
                    assert!(cached_len() <= PREVIEW_INKS_CAPACITY);
                }
            }
        }
        rest_preview_inks();
        assert_eq!(cached_len(), 0, "a window rest drops the preview colours");
    }

    #[test]
    fn an_edited_variant_never_reuses_the_previous_variants_inks() {
        let before = preset_variant(PresetId::Aiden, Scheme::Light);
        let mut after = before.clone();
        after.background = "#202020".to_owned();
        after.foreground = "#f0f0f0".to_owned();
        after.preset = ThemeSelection::Custom;
        let first = preview_inks(&before, Scheme::Light);
        let second = preview_inks(&after, Scheme::Light);
        assert_eq!(second, PreviewInks::resolve(&after, Scheme::Light));
        assert_ne!(first.bg, second.bg, "the edit changes the preview background");
        assert_eq!(preview_inks(&before, Scheme::Light), first);
    }

    #[test]
    fn experimental_text_renderer_section_is_hidden_by_default_and_selectable_when_opted_in() {
        use aiden_rune_test::Harness;
        use aiden_settings_core::SettingsSection;
        use aiden_ui::platform::TextRendererPref;

        fn mount_page(s: &crate::fake::FakeSettingsHost, cx: &mut rune::Cx<crate::fake::FakeSettingsHost>) -> El {
            let look = s.settings_look_for_cx(cx.system_contrast(), cx.render_tier());
            page(s, &look)
        }

        // Default host returns `None` from `experimental_text_renderer()`: group must not mount.
        let mut default_host = crate::fake::FakeSettingsHost::new(SettingsSection::Appearance);
        default_host.appearance = Some(AppearanceConfig::default());
        let h_default = Harness::mount(default_host, mount_page, (800.0, 3200.0), false);
        assert!(h_default.by_key(TEXT_RENDERER_GROUP_KEY).is_none(), "selector must stay hidden by default");

        // Opt-in host mounts the real `page(s, &look)` with the Windfoil selector and updates host state when clicked.
        let mut optin_host = crate::fake::FakeSettingsHost::new(SettingsSection::Appearance);
        optin_host.appearance = Some(AppearanceConfig::default());
        optin_host.experimental_text_renderer = Some(TextRendererPref::Default);
        let mut h_optin = Harness::mount(optin_host, mount_page, (800.0, 3200.0), false);
        assert!(h_optin.by_key(TEXT_RENDERER_GROUP_KEY).is_some());
        let windfoil_key = option_key(TEXT_RENDERER_GROUP_KEY, "windfoil");
        assert!(h_optin.by_key(&windfoil_key).is_some());
        assert!(h_optin.by_key(&option_key(TEXT_RENDERER_GROUP_KEY, "windfoil-chromium")).is_some());
        assert!(h_optin.by_key(&option_key(TEXT_RENDERER_GROUP_KEY, "windfoil-rgb")).is_some());
        assert!(h_optin.click(&windfoil_key));
        assert_eq!(h_optin.state().experimental_text_renderer, Some(TextRendererPref::Windfoil));
    }
}

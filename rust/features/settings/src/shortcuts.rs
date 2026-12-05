//! Settings → Keyboard shortcuts (`shortcut-settings.tsx`), read-only in v0.1: the search,
//! the Global and In-app groups with each command's runtime and source badges and its chord.
//! Recording, resetting and enabling bindings are v0.2; the Built-in keys group waits on
//! `BUILT_IN_KEYS` being ported.

use aiden_core::Platform;
use aiden_keymap::{
    COMMANDS, CommandCategory, CommandDefinition, KeyboardPlatform, aria_key_shortcut_for_platform,
    pretty_accelerator_for_platform,
};
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::settings::{Chrome, field_set};
use aiden_ui::components::text::{BadgeColor, badge};
use rune::{El, col, icon, row, text};

use crate::Look;
use crate::host::{GlobalShortcutState, SettingsHost};

/// The page's copy, verbatim.
pub mod copy {
    pub const TITLE: &str = "Keyboard shortcuts";
    pub const DESCRIPTION: &str = "One command map powers the app, command palette, menus, and these controls. Global shortcuts work while Aiden is in the background.";
    pub const SEARCH_NOUN: &str = "keyboard shortcuts";
    pub const SEARCH_PLACEHOLDER: &str = "Search shortcuts…";
    pub const GLOBAL: &str = "Global shortcuts";
    pub const IN_APP: &str = "In-app shortcuts";
    pub const IN_APP_BADGE: &str = "In app";
    pub const GLOBAL_ACTIVE: &str = "Global · Active";
    pub const GLOBAL_UNAVAILABLE: &str = "Global · Unavailable";
    pub const GLOBAL_OFF: &str = "Global · Off";
    pub const DISABLED: &str = "Disabled";
    pub const DEFAULT: &str = "Default";
    pub const CUSTOM: &str = "Custom";

    /// The empty search result.
    pub fn no_match(query: &str) -> String {
        format!("No shortcuts match “{query}”.")
    }
}

pub const PAGE_KEY: &str = "shortcuts-page";
pub const SEARCH_KEY: &str = "shortcuts-search";
pub const EMPTY_KEY: &str = "shortcuts-no-match";

/// A command row's key.
pub fn row_key(command: &CommandDefinition) -> String {
    format!("shortcut-{}", command.id.as_str())
}

fn keyboard_platform(platform: Platform) -> KeyboardPlatform {
    match platform {
        Platform::MacOs => KeyboardPlatform::Darwin,
        Platform::Linux => KeyboardPlatform::Linux,
        Platform::Other => KeyboardPlatform::Other,
    }
}

fn category_name(category: CommandCategory) -> &'static str {
    match category {
        CommandCategory::Aiden => "Aiden",
        CommandCategory::Chat => "Chat",
        CommandCategory::Navigate => "Navigate",
        CommandCategory::Tools => "Tools",
        CommandCategory::Settings => "Settings",
    }
}

/// The commands the page lists for a query (`visible`): shown in Settings, its capability on,
/// and the query found in its title, description, category, keywords or chord.
pub fn visible_commands<H: SettingsHost>(host: &H, query: &str) -> Vec<&'static CommandDefinition> {
    let query = query.trim().to_lowercase();
    let kp = keyboard_platform(host.platform());
    COMMANDS
        .iter()
        .filter(|command| {
            if !command.show_in_settings {
                return false;
            }
            if command.requires_capability.is_some_and(|cap| !host.command_capability(cap)) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let binding = host.effective_binding(command.id);
            let mut parts: Vec<String> = vec![
                command.title.to_owned(),
                command.description.to_owned(),
                category_name(command.category).to_owned(),
            ];
            parts.extend(command.keywords.iter().map(|k| (*k).to_owned()));
            if let Some(b) = binding.as_deref().filter(|b| !b.is_empty()) {
                parts.push(b.to_owned());
                parts.push(pretty_accelerator_for_platform(Some(b), kp));
                if let Some(aria) = aria_key_shortcut_for_platform(Some(b), kp) {
                    parts.push(aria);
                }
            }
            parts.join(" ").to_lowercase().contains(&query)
        })
        .collect()
}

/// The source badge: Disabled, Default or Custom.
pub fn source_label<H: SettingsHost>(host: &H, command: &CommandDefinition) -> &'static str {
    match host.effective_binding(command.id) {
        None => copy::DISABLED,
        Some(binding) if !host.binding_overridden(command.id) || Some(binding.as_str()) == command.default_binding => {
            copy::DEFAULT
        }
        Some(_) => copy::CUSTOM,
    }
}

fn search_access<H: SettingsHost>(host: &mut H) -> &mut rune::TextEdit {
    &mut host.settings_ui_mut().shortcut_search
}

fn set_search_focus<H: SettingsHost>(host: &mut H, on: bool) {
    host.settings_ui_mut().shortcut_search_focused = on;
}

/// The page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.settings_ui();
    let query = ui.shortcut_search.text.clone();
    let visible = visible_commands(host, &query);

    let heading = col()
        .key("shortcuts-heading")
        .mx(4.0)
        .mb(26.0)
        .child(text(copy::TITLE).role("heading").level(1).label(copy::TITLE).font(t.settings_h1).color(p.text))
        .child(text(copy::DESCRIPTION).font(t.regular).color(p.text2).mt(4.0).max_w(672.0).wrap());

    let search = ListSearch {
        key: SEARCH_KEY,
        noun: copy::SEARCH_NOUN,
        placeholder: Some(copy::SEARCH_PLACEHOLDER),
        aria_label: None,
        edit: &ui.shortcut_search,
        access: search_access::<H>,
        full_width: true,
        clearable: true,
        clear_label: None,
        focus: Focus { focused: ui.shortcut_search_focused, set: set_search_focus::<H> },
    }
    .build(p, t);

    let mut page = col().key(PAGE_KEY).w_full().child(heading).child(col().w_full().mb(28.0).child(search));
    for (key, title, global) in [("shortcuts-global", copy::GLOBAL, true), ("shortcuts-in-app", copy::IN_APP, false)] {
        let rows: Vec<El> =
            visible.iter().filter(|c| c.global == global).map(|c| shortcut_row(host, c, look)).collect();
        if !rows.is_empty() {
            page = page.child(field_set(key, title, None, rows, Chrome::Settings, p, t));
        }
    }
    if visible.is_empty() {
        page = page.child(
            text(copy::no_match(query.trim()))
                .key(EMPTY_KEY)
                .role("status")
                .font(t.regular)
                .color(p.text2)
                .py(32.0)
                .w_full()
                .align(rune::Align::Center),
        );
    }
    page
}

fn runtime_badge<H: SettingsHost>(host: &H, command: &CommandDefinition, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    if !command.global {
        return badge(copy::IN_APP_BADGE, BadgeColor::Gray, false, p, t);
    }
    match host.global_shortcut_state(command.id) {
        GlobalShortcutState::Active => badge(copy::GLOBAL_ACTIVE, BadgeColor::Green, false, p, t),
        GlobalShortcutState::Unavailable(_) => badge(copy::GLOBAL_UNAVAILABLE, BadgeColor::Red, false, p, t),
        GlobalShortcutState::Off => badge(copy::GLOBAL_OFF, BadgeColor::Gray, false, p, t),
    }
}

/// `ShortcutRow`, read-only: title, badges, description and the chord.
fn shortcut_row<H: SettingsHost>(host: &H, command: &CommandDefinition, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let binding = host.effective_binding(command.id);
    let kp = keyboard_platform(host.platform());
    let pretty = pretty_accelerator_for_platform(binding.as_deref(), kp);
    let title = row()
        .items_center()
        .gap(8.0)
        .flex_wrap()
        .child(text(command.title).font(t.strong).color(p.text))
        .child(runtime_badge(host, command, look))
        .child(badge(source_label(host, command), BadgeColor::Gray, false, p, t));
    let copy_col = col()
        .min_w(192.0)
        .grow(1.0)
        .child(title)
        .child(text(command.description).font(t.small).color(p.text2).mt(2.0).max_w(608.0).wrap());
    let chord = row()
        .key(format!("{}-binding", row_key(command)))
        .role("code")
        .label(pretty.clone())
        .items_center()
        .gap(8.0)
        .min_w(112.0)
        .h(28.0)
        .px(10.0)
        .radius(aiden_theme::generated::RADII.button)
        .fill(p.control)
        .child(icon(&aiden_icons::lucide::KEYBOARD, 16.0).color(p.text2))
        .child(text(pretty).font(t.button).color(p.text));
    row()
        .key(row_key(command))
        .role("group")
        .label(command.title)
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(12.0)
        .px(16.0)
        .py(14.0)
        .child(copy_col)
        .child(row().items_center().gap(8.0).child(chord))
}

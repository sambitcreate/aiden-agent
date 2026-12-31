//! Settings → Keyboard shortcuts (`shortcut-settings.tsx`): the search, the Global, Composer and
//! In-app groups with each command's runtime and source badges, its chord recorder, Reset and
//! enable switch, the "Shortcut not changed" callout (with "Replace existing shortcut" for a
//! conflict), and the read-only Built-in keys group (`BUILT_IN_KEYS`).

use aiden_core::Platform;
use aiden_keymap::{
    BUILT_IN_KEYS, BuiltInKey, COMMANDS, CommandCategory, CommandDefinition, CommandId, CommandScope, KeyboardPlatform,
    aria_key_shortcut_for_platform, pretty_accelerator_for_platform,
};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{Focus, ListSearch};
use aiden_ui::components::text::{BadgeColor, badge, kbd};
use rune::{El, Key, KeyEvent, Tx, col, icon, row, text};

use crate::Look;
use crate::host::{GlobalShortcutState, SettingsHost, ShortcutMutation};

/// The page's copy, verbatim.
pub mod copy {
    pub const TITLE: &str = "Keyboard shortcuts";
    pub const DESCRIPTION: &str = "One command map powers the app, command palette, menus, and these controls. Global shortcuts work while Aiden is in the background.";
    pub const SEARCH_NOUN: &str = "keyboard shortcuts";
    pub const SEARCH_PLACEHOLDER: &str = "Search shortcuts…";
    pub const GLOBAL: &str = "Global shortcuts";
    pub const COMPOSER: &str = "Composer";
    pub const IN_APP: &str = "In-app shortcuts";
    pub const IN_APP_BADGE: &str = "In app";
    pub const GLOBAL_ACTIVE: &str = "Global · Active";
    pub const GLOBAL_UNAVAILABLE: &str = "Global · Unavailable";
    pub const GLOBAL_OFF: &str = "Global · Off";
    pub const DISABLED: &str = "Disabled";
    pub const DEFAULT: &str = "Default";
    pub const CUSTOM: &str = "Custom";
    pub const BUILT_IN_KEYS: &str = "Built-in keys";
    pub const BUILT_IN_INTRO: &str = "These can’t be changed.";
    pub const BUILT_IN_OR: &str = "or";
    pub const RESET: &str = "Reset";
    pub const PRESS_KEYS: &str = "Press keys…";
    pub const RECORDING_HINT: &str = "Press a modifier and key. Escape cancels; Tab moves on.";
    /// The hint for a message box key, which may be a bare Return.
    pub const COMPOSER_RECORDING_HINT: &str = "Press Return or a modifier and key. Escape cancels; Tab moves on.";
    pub const NOT_CHANGED: &str = "Shortcut not changed";
    pub const REPLACE: &str = "Replace existing shortcut";
    pub const DISMISS_ERROR: &str = "Dismiss error";
    pub const UPDATED: &str = "Shortcut updated";
    pub const UPDATE_FAILED: &str = "The shortcut could not be updated.";

    /// The success toast for a new chord.
    pub fn set_to(title: &str, pretty: &str) -> String {
        format!("{title} set to {pretty}")
    }

    /// The second sentence of the Built-in keys intro when `shortcuts.show` has a binding.
    pub fn built_in_sheet_note(binding: &str) -> String {
        format!(" {binding} lists every key at once.")
    }

    /// The empty search result.
    pub fn no_match(query: &str) -> String {
        format!("No shortcuts match “{query}”.")
    }
}

pub const PAGE_KEY: &str = "shortcuts-page";
pub const SEARCH_KEY: &str = "shortcuts-search";
pub const EMPTY_KEY: &str = "shortcuts-no-match";
pub const BUILT_IN_GROUP_KEY: &str = "shortcuts-built-in";

const GLOBAL_GROUP_KEY: &str = "shortcuts-global";
pub const COMPOSER_GROUP_KEY: &str = "shortcuts-composer";
const IN_APP_GROUP_KEY: &str = "shortcuts-in-app";

/// The group a command's row is in.
fn group_of(command: &CommandDefinition) -> &'static str {
    match command.scope {
        _ if command.global => GLOBAL_GROUP_KEY,
        CommandScope::Composer => COMPOSER_GROUP_KEY,
        _ => IN_APP_GROUP_KEY,
    }
}

/// A command row's key.
pub fn row_key(command: &CommandDefinition) -> String {
    format!("shortcut-{}", command.id.as_str())
}

/// A command row's recorder button key.
pub fn record_key(id: CommandId) -> String {
    format!("shortcut-{}-record", id.as_str())
}

/// A command row's enable/disable switch key.
pub fn switch_key(id: CommandId) -> String {
    format!("shortcut-{}-switch", id.as_str())
}

/// Updates the active recorder command and notifies the host (`shortcut:setRecording`).
fn set_recording(host: &mut dyn SettingsHost, next: Option<CommandId>) {
    let was = host.settings_ui().shortcut_editor.recording.is_some();
    host.settings_ui_mut().shortcut_editor.recording = next;
    let is = next.is_some();
    if was != is {
        host.set_shortcut_recording(is);
    }
}

/// Releases shortcut-recorder suspension when leaving/unmounting the Keyboard shortcuts page.
pub fn release_recording(host: &mut dyn SettingsHost) {
    host.settings_ui_mut().shortcut_editor.recording = None;
    host.set_shortcut_recording(false);
}

/// Finishes an in-flight shortcut save (`shortcut:set` resolved or rejected): the toast, or on
/// a refusal the "Shortcut not changed" callout, offering the replacement for a conflict.
pub fn finish_mutation(host: &mut dyn SettingsHost, result: Result<(), String>) {
    let kp = keyboard_platform(host.platform());
    set_recording(host, None);
    let editor = &mut host.settings_ui_mut().shortcut_editor;
    editor.saving = false;
    let mutation = editor.in_flight.take();
    let wanted = match &mutation {
        Some(ShortcutMutation::SetBinding { command_id, binding: Some(binding) })
        | Some(ShortcutMutation::Replace { command_id, binding }) => Some((*command_id, binding.clone())),
        _ => None,
    };
    match result {
        Ok(()) => {
            editor.error = None;
            let message = match &wanted {
                Some((id, binding)) => {
                    copy::set_to(aiden_keymap::command(*id).title, &pretty_accelerator_for_platform(Some(binding), kp))
                }
                None => copy::UPDATED.to_owned(),
            };
            host.toast_success(&message, None);
        }
        Err(message) => {
            let message = if message.is_empty() { copy::UPDATE_FAILED.to_owned() } else { message };
            editor.pending_replacement = wanted.filter(|_| message.contains("already used by"));
            // The page's alert says it; a toast would say it twice.
            editor.error = Some(message);
        }
    }
}

/// `apply`: one save at a time; a change made while one is saving is ignored, not queued.
fn dispatch_mutation(host: &mut dyn SettingsHost, mutation: ShortcutMutation) {
    if host.settings_ui().shortcut_editor.saving {
        return;
    }
    set_recording(host, None);
    let editor = &mut host.settings_ui_mut().shortcut_editor;
    editor.saving = true;
    editor.error = None;
    editor.pending_replacement = None;
    editor.in_flight = Some(mutation.clone());
    if let Some(res) = host.start_shortcut_mutation(mutation) {
        finish_mutation(host, res);
    }
}

/// `acceleratorFromKeyboardEvent` for a Rune key press, through the one Rune→DOM key adapter.
fn recorded_accelerator(scope: CommandScope, ev: &KeyEvent, tx: &Tx, platform: Platform) -> Option<String> {
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, platform);
    aiden_keymap::accelerator_from_keyboard_event_in(scope, &dom.event, keyboard_platform(platform))
}

/// A command row's Reset button key.
pub fn reset_key(id: CommandId) -> String {
    format!("shortcut-{}-reset", id.as_str())
}

/// The "Replace existing shortcut" button key.
pub const REPLACE_KEY: &str = "shortcuts-replace";
/// The refused change's close button.
pub const DISMISS_ERROR_KEY: &str = "shortcuts-error-dismiss";
/// The "Shortcut not changed" callout key.
pub const ERROR_KEY: &str = "shortcuts-error";

/// A built-in key row's key.
pub fn built_in_row_key(entry: &BuiltInKey) -> String {
    format!("shortcut-builtin-{}", entry.id)
}

pub(crate) fn keyboard_platform(platform: Platform) -> KeyboardPlatform {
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

/// The built-in keys the page lists for a query (`builtIn`): its capability on, and the query
/// found in its title, description, or pretty accelerators.
pub fn visible_built_in_keys<H: SettingsHost>(host: &H, query: &str) -> Vec<&'static BuiltInKey> {
    let query = query.trim().to_lowercase();
    let kp = keyboard_platform(host.platform());
    BUILT_IN_KEYS
        .iter()
        .filter(|entry| {
            if entry.requires_capability.is_some_and(|cap| !host.command_capability(cap)) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let mut parts = vec![entry.title.to_owned(), entry.description.to_owned()];
            for key in entry.keys.iter().chain(entry.also_keys.iter()) {
                parts.push(pretty_accelerator_for_platform(Some(key), kp));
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

fn set_search_focus(host: &mut dyn SettingsHost, on: bool) {
    host.settings_ui_mut().shortcut_search_focused = on;
}

/// The page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.settings_ui();
    let query = ui.shortcut_search.text.clone();
    let visible = visible_commands(host, &query);
    let built_in = visible_built_in_keys(host, &query);
    let kp = keyboard_platform(host.platform());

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
        focus: Focus {
            focused: ui.shortcut_search_focused,
            set: |host: &mut H, value: bool| set_search_focus(host, value),
        },
    }
    .build(p, t);

    let mut page = col().key(PAGE_KEY).w_full().child(col().w_full().mb(28.0).child(search));
    if let Some(err) = &ui.shortcut_editor.error {
        let red = p.status(aiden_ui::pal::Tone::Red);
        let mut copy_col = col()
            .min_w(0.0)
            .grow(1.0)
            .gap(4.0)
            .child(text(copy::NOT_CHANGED).font(t.small_strong).color(red.ink))
            .child(text(err.clone()).font(t.small).color(p.text2).wrap());
        if let Some((command_id, binding)) = ui.shortcut_editor.pending_replacement.clone() {
            copy_col = copy_col.child(
                row().mt(8.0).child(
                    Button::new(REPLACE_KEY, copy::REPLACE)
                        .variant(Variant::Filled)
                        .size(Size::Small)
                        .disabled(ui.shortcut_editor.saving)
                        .on_press(move |s: &mut H, _tx: &mut Tx| {
                            dispatch_mutation(s, ShortcutMutation::Replace { command_id, binding: binding.clone() });
                        })
                        .build(p, t),
                ),
            );
        }
        let callout = row()
            .key(ERROR_KEY)
            .role("alert")
            .w_full()
            .items_start()
            .justify_between()
            .mb(28.0)
            .gap(12.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(red.surface)
            .padding(12.0)
            .child(copy_col)
            .child(
                Button::new(DISMISS_ERROR_KEY, copy::DISMISS_ERROR)
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&aiden_icons::lucide::X)
                    .icon_only()
                    .on_press(|s: &mut H, _tx: &mut Tx| {
                        let editor = &mut s.settings_ui_mut().shortcut_editor;
                        editor.error = None;
                        editor.pending_replacement = None;
                    })
                    .build(p, t),
            );
        page = page.child(callout);
    }
    for (key, title) in
        [(GLOBAL_GROUP_KEY, copy::GLOBAL), (COMPOSER_GROUP_KEY, copy::COMPOSER), (IN_APP_GROUP_KEY, copy::IN_APP)]
    {
        let commands: Vec<_> = visible.iter().filter(|c| group_of(c) == key).collect();
        let last = commands.len().saturating_sub(1);
        let rows: Vec<El> = commands.iter().enumerate().map(|(i, c)| shortcut_row(host, c, i < last, look)).collect();
        if !rows.is_empty() {
            page = page.child(crate::widgets::settings_group_flow(key, title, rows, look));
        }
    }
    if !built_in.is_empty() {
        let mut intro_text = copy::BUILT_IN_INTRO.to_owned();
        if let Some(sheet) = host.effective_binding(CommandId::ShortcutsShow).filter(|b| !b.is_empty()) {
            intro_text.push_str(&copy::built_in_sheet_note(&pretty_accelerator_for_platform(Some(&sheet), kp)));
        }
        let intro = col()
            .key("shortcuts-built-in-intro")
            .w_full()
            .px(16.0)
            .pt(14.0)
            .pb(4.0)
            .child(text(intro_text).font(t.small).color(p.text2).wrap());
        let last = built_in.len() - 1;
        let mut rows: Vec<El> =
            built_in.iter().enumerate().map(|(i, entry)| built_in_row(entry, kp, i < last, look)).collect();
        // The intro is the card's first child, above the first row.
        let first = rows.remove(0);
        rows.insert(0, col().w_full().child(intro).child(first));
        page = page.child(crate::widgets::settings_group_flow(BUILT_IN_GROUP_KEY, copy::BUILT_IN_KEYS, rows, look));
    }
    if visible.is_empty() && built_in.is_empty() {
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

fn runtime_badge(host: &dyn SettingsHost, command: &CommandDefinition, look: &Look) -> El {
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

/// `ShortcutRow`: title, badges, description, recorder button, and enable/disable switch.
fn shortcut_row<H: SettingsHost + 'static>(host: &H, command: &CommandDefinition, separated: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let binding = host.effective_binding(command.id);
    let enabled = binding.is_some();
    let can_enable = enabled || host.retained_binding(command.id).is_some() || command.default_binding.is_some();
    let overridden = host.binding_overridden(command.id);
    let kp = keyboard_platform(host.platform());
    let pretty = pretty_accelerator_for_platform(binding.as_deref(), kp);
    let recording = host.settings_ui().shortcut_editor.recording == Some(command.id);
    let (id, scope) = (command.id, command.scope);
    let title = row()
        .items_center()
        .gap(8.0)
        .flex_wrap()
        .child(text(command.title).font(t.strong).color(p.text))
        .child(runtime_badge(host, command, look))
        .child(badge(source_label(host, command), BadgeColor::Gray, false, p, t));
    let copy_col = col()
        .min_w(192.0)
        .grow(1000.0)
        .child(title)
        .child(text(command.description).font(t.small).color(p.text2).mt(2.0).max_w(608.0).wrap());
    let record_label = if recording {
        format!("Recording shortcut for {}", command.title)
    } else {
        format!("Change shortcut for {}", command.title)
    };
    // `<Button size="small" variant={recording ? "accent" : "filled"}>` (shortcut-settings.tsx:109).
    let recorder = Button::new(record_key(id), if recording { copy::PRESS_KEYS.to_owned() } else { pretty })
        .aria_label(record_label)
        .variant(if recording { Variant::Accent } else { Variant::Filled })
        .size(Size::Small)
        .icon(&aiden_icons::lucide::KEYBOARD)
        .on_press(move |s: &mut H, _tx: &mut Tx| {
            if s.settings_ui().shortcut_editor.saving {
                return;
            }
            let cur = s.settings_ui().shortcut_editor.recording;
            set_recording(s, if cur == Some(id) { None } else { Some(id) });
        })
        .build(p, t)
        .min_w(112.0)
        .on_focus_change(move |s: &mut H, focused: bool, _tx: &mut Tx| {
            if !focused && s.settings_ui().shortcut_editor.recording == Some(id) {
                set_recording(s, None);
            }
        })
        .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            if s.settings_ui().shortcut_editor.recording != Some(id) {
                return false;
            }
            if ev.key == Key::Escape {
                set_recording(s, None);
                return true;
            }
            // Tab cancels and lets focus move on.
            if ev.key == Key::Tab {
                set_recording(s, None);
                return false;
            }
            if let Some(accel) = recorded_accelerator(scope, ev, tx, s.platform()) {
                dispatch_mutation(s, ShortcutMutation::SetBinding { command_id: id, binding: Some(accel) });
            }
            // `preventDefault` for every other key while recording.
            true
        });
    let switch_label = if enabled { format!("Disable {}", command.title) } else { format!("Enable {}", command.title) };
    let mut toggle = switch(
        &switch_key(id),
        &switch_label,
        enabled,
        move |s: &mut H| {
            dispatch_mutation(s, ShortcutMutation::SetDisabled { command_id: id, disabled: enabled });
        },
        p,
    );
    if !can_enable {
        toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    let mut controls = row().grow(1.0).justify_end().items_center().gap(8.0);
    if overridden {
        controls = controls.child(
            Button::new(reset_key(id), copy::RESET)
                .aria_label(format!("Reset shortcut for {}", command.title))
                .variant(Variant::Transparent)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::ROTATE_CCW)
                .on_press(move |s: &mut H, _tx: &mut Tx| {
                    dispatch_mutation(s, ShortcutMutation::Reset { command_id: id });
                })
                .build(p, t),
        );
    }
    let line = row()
        .w_full()
        .items_center()
        .flex_wrap()
        .gap(12.0)
        .child(copy_col)
        .child(controls.child(recorder).child(toggle));
    let mut body = col().key(row_key(command)).w_full().px(16.0).py(14.0).child(line);
    if recording {
        let hint = if scope.allows_bare_return() { copy::COMPOSER_RECORDING_HINT } else { copy::RECORDING_HINT };
        body = body.child(text(hint).role("status").font(t.small).color(p.text2).mt(8.0).wrap());
    }
    if let GlobalShortcutState::Unavailable(Some(why)) = host.global_shortcut_state(id) {
        let ink = p.status(aiden_ui::pal::Tone::Red).ink;
        body = body.child(
            row()
                .role("alert")
                .label(why.clone())
                .items_start()
                .gap(6.0)
                .mt(8.0)
                .child(icon(&aiden_icons::lucide::TRIANGLE_ALERT, 14.0).color(ink).mt(2.0).a11y_hidden())
                .child(text(why).font(t.small).color(ink).wrap()),
        );
    }
    if separated {
        body = body.child(crate::widgets::flow_separator(look));
    }
    body
}

/// Display-only accelerator chips for a `BuiltInKey` (`KeyCombo`).
fn key_group(keys: &[&str], kp: KeyboardPlatform, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut group = row().items_center().gap(4.0);
    for (i, key) in keys.iter().enumerate() {
        if i > 0 {
            group = group.child(text("/").font(t.mini).color(p.text3).a11y_hidden());
        }
        group = group.child(kbd(pretty_accelerator_for_platform(Some(key), kp), p, t));
    }
    group
}

fn key_combo(entry: &BuiltInKey, kp: KeyboardPlatform, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut combo = row()
        .key(format!("{}-keys", built_in_row_key(entry)))
        .items_center()
        .justify_end()
        .flex_wrap()
        .gap(4.0)
        .child(key_group(entry.keys, kp, look));
    if !entry.also_keys.is_empty() {
        combo = combo.child(text(copy::BUILT_IN_OR).font(t.mini).color(p.text3)).child(key_group(
            entry.also_keys,
            kp,
            look,
        ));
    }
    combo
}

/// `BuiltInKeyRow`: title, description, and display-only `KeyCombo` chips.
fn built_in_row(entry: &BuiltInKey, kp: KeyboardPlatform, separated: bool, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let copy_col = col()
        .min_w(0.0)
        .grow(1.0)
        // `<Text variant="strong">` is an inline `<span>`, so its line box inherits the body's
        // 1.5 line-height (21 at 14 pt) rather than `--text-strong--line-height` (20).
        .child(text(entry.title).font(t.strong.lh(t.strong.size * 1.5)).color(p.text))
        .child(text(entry.description).font(t.small).color(p.text2).mt(2.0).max_w(608.0).wrap());
    let line = row().w_full().items_start().gap(12.0).child(copy_col).child(key_combo(entry, kp, look));
    let mut body = col().key(built_in_row_key(entry)).w_full().px(16.0).py(14.0).child(line);
    if separated {
        body = body.child(crate::widgets::flow_separator(look));
    }
    body
}

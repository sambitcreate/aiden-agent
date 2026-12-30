//! Quick Chat preferences card rendered inside Settings → Appearance
//! (`renderer/components/settings/quick-chat-settings.tsx`).
//! Follows `docs/settings-design-system.md` (`FieldSet`, `Field`, `Select`, `Switch`).

use std::rc::Rc;

use aiden_json::json;
use aiden_keymap::CommandId;
use aiden_keymap::accelerator::{KeyboardPlatform, pretty_accelerator_for_platform};
use aiden_settings_core::subparsers::QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES;
use aiden_ui::components::controls;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::components::settings::FieldLayout;
use rune::{El, Tx, col, row};

use crate::Look;
use crate::host::{OpenSelect, SettingsHost};
use crate::widgets::{field, field_with_hint, info_hint};

/// Element keys for the Quick Chat settings card.
pub const GROUP_KEY: &str = "quick-chat-settings";
pub const MODE_KEY: &str = "quick-chat-default-mode";
pub const KEEP_OPEN_KEY: &str = "quick-chat-keep-open-on-blur";

/// Copy, verbatim from `renderer/components/settings/quick-chat-settings.tsx`.
pub mod copy {
    pub const TITLE: &str = "Quick Chat";
    pub const DEFAULT_MODE_LABEL: &str = "Default chat mode";
    pub const DEFAULT_MODE_ARIA: &str = "Default Quick Chat mode";
    pub const DEFAULT_MODE_FALLBACK_DESC: &str =
        "Where new floating Quick Chats start. Temporary chats stay out of your sidebar until you save or attach them.";
    pub const KEEP_OPEN_LABEL: &str = "Keep mini-modal open when clicking outside";
    pub const KEEP_OPEN_DESC: &str = "Keep Quick Chat pinned on screen after sending a message while switching apps.";
    pub const KEEP_OPEN_HINT: &str = "Press Escape or the close button to hide the pinned conversation.";
    pub const MODE_SAVE_ERROR: &str = "Couldn’t change the default Quick Chat mode.";
    pub const KEEP_OPEN_SAVE_ERROR: &str = "Couldn’t change whether Quick Chat stays open when clicking outside.";

    pub fn default_mode_description(shortcut_label: Option<&str>) -> String {
        match shortcut_label {
            Some(label) if !label.is_empty() => format!(
                "Where new chats opened with {label} start. Temporary chats stay out of your sidebar until you save or attach them."
            ),
            _ => DEFAULT_MODE_FALLBACK_DESC.to_owned(),
        }
    }
}

/// Display label for a stored `quickChatDefaultPersistence` value.
#[must_use]
pub fn persistence_label(value: &str) -> &'static str {
    match value {
        "noWorkspace" => "No workspace",
        "lastWorkspace" => "Last used workspace",
        _ => "Temporary",
    }
}

/// Stored `quickChatDefaultPersistence` value, defaulting to `"ephemeral"`.
#[must_use]
pub fn current_default_persistence<H: SettingsHost>(host: &H) -> &'static str {
    let raw = host.app_settings().and_then(|s| s.extra.get("quickChatDefaultPersistence")).and_then(|v| v.as_str());
    match raw {
        Some("noWorkspace") => "noWorkspace",
        Some("lastWorkspace") => "lastWorkspace",
        _ => "ephemeral",
    }
}

/// Stored `quickChatKeepOpenOnBlur` value, defaulting to `true`.
#[must_use]
pub fn current_keep_open_on_blur(host: &dyn SettingsHost) -> bool {
    host.app_settings().and_then(|s| s.extra.get("quickChatKeepOpenOnBlur")).and_then(|v| v.as_bool()) != Some(false)
}

/// All `(wire value, display label)` choices for Default chat mode.
#[must_use]
pub fn persistence_options() -> Vec<(&'static str, &'static str)> {
    QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES.iter().map(|&v| (v, persistence_label(v))).collect()
}

/// The card's save banner.
const SAVES: &str = "quick-chat";

/// Persist a `quickChatDefaultPersistence` change through the shared inline save banner.
pub fn save_default_persistence<H: SettingsHost>(host: &mut H, value: &str) {
    if !QUICK_CHAT_DEFAULT_PERSISTENCE_VALUES.contains(&value) || value == current_default_persistence(host) {
        return;
    }
    let _ = crate::save_banner::save_patch(
        host,
        SAVES,
        json!({ "quickChatDefaultPersistence": value }),
        copy::MODE_SAVE_ERROR,
        crate::save_banner::SaveOptions::default(),
    );
}

/// Persist a `quickChatKeepOpenOnBlur` toggle through the shared inline save banner.
pub fn save_keep_open_on_blur(host: &mut dyn SettingsHost, checked: bool) {
    let _ = crate::save_banner::save_patch(
        host,
        SAVES,
        json!({ "quickChatKeepOpenOnBlur": checked }),
        copy::KEEP_OPEN_SAVE_ERROR,
        crate::save_banner::SaveOptions::default(),
    );
}

/// Renders the `Quick Chat` card (`<QuickChatSettings />`), with its save banner above it.
pub fn section<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let loading = host.app_settings().is_none();
    let default_persistence = current_default_persistence(host);
    let mode_label = persistence_label(default_persistence);
    let keep_open = current_keep_open_on_blur(host);
    let shortcut_label = host
        .effective_binding(CommandId::QuickChatToggle)
        .map(|accel| pretty_accelerator_for_platform(Some(&accel), KeyboardPlatform::from_host(host.platform())));
    let mode_desc = copy::default_mode_description(shortcut_label.as_deref());

    let is_open = host.settings_ui().open_select == Some(OpenSelect::QuickChatDefaultPersistence);
    let trigger = select_trigger(
        MODE_KEY,
        copy::DEFAULT_MODE_ARIA,
        mode_label,
        is_open,
        (SelectSize::Small, loading),
        move |s: &mut H| {
            let ui = s.settings_ui_mut();
            ui.open_select = if ui.open_select == Some(OpenSelect::QuickChatDefaultPersistence) {
                None
            } else {
                Some(OpenSelect::QuickChatDefaultPersistence)
            };
            ui.select_highlight = None;
        },
        p,
        t,
    );
    // `w-48 max-w-full`: 192 px at the field's control column end.
    let mut mode_control = row().w_full().justify_end().child(trigger.w(192.0).min_w(0.0).shrink());
    if is_open {
        let entries: Vec<MenuEntry> = persistence_options()
            .into_iter()
            .map(|(id, label)| MenuEntry::Option { item: MenuItem::new(id, label), checked: id == default_persistence })
            .collect();
        mode_control = mode_control.child(menu(
            &format!("{MODE_KEY}-menu"),
            MODE_KEY,
            &entries,
            host.settings_ui().select_highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
                    s.settings_ui_mut().open_select = None;
                    s.settings_ui_mut().select_highlight = None;
                    save_default_persistence(s, id);
                    tx.focus(MODE_KEY, true);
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

    let mode_row = field(
        &format!("{MODE_KEY}-row"),
        copy::DEFAULT_MODE_LABEL,
        Some(&mode_desc),
        mode_control,
        FieldLayout::Split,
        look,
    );

    let blur_switch = controls::switch(
        KEEP_OPEN_KEY,
        copy::KEEP_OPEN_LABEL,
        keep_open,
        move |s: &mut H| {
            if s.app_settings().is_some() {
                let next = !current_keep_open_on_blur(s);
                save_keep_open_on_blur(s, next);
            }
        },
        p,
    );
    let blur_switch = if loading { blur_switch.disabled(true) } else { blur_switch };
    let blur_row = field_with_hint(
        &format!("{KEEP_OPEN_KEY}-row"),
        copy::KEEP_OPEN_LABEL,
        Some(copy::KEEP_OPEN_DESC),
        Some(info_hint(host, &format!("{KEEP_OPEN_KEY}-hint"), "Quick Chat pinning", copy::KEEP_OPEN_HINT, look)),
        blur_switch,
        FieldLayout::Trailing,
        look,
    );

    let summary = format!("{mode_label} · {}", if keep_open { "Stays open" } else { "Hides on click outside" });
    col()
        .w_full()
        .children(crate::save_banner::save_banner::<H>(host, SAVES, 28.0, look))
        .child(crate::folds::PageFold::QuickChat.view(host, &summary, false, vec![mode_row, blur_row], look))
}

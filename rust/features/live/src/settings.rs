//! Aiden Live settings (`renderer/components/settings/live-chat-access-settings.tsx`,
//! `live-voice-approval-settings.tsx`).

use aiden_live::live_voice_phrases::{LIVE_VOICE_LANGUAGES, LiveVoicePhraseKind, live_voice_phrases};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::{Pal, Type};
use rune::{El, col, text};

/// Settings → Aiden Live preferences shown on the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AidenLiveSettings {
    /// "Let Live use the open chat".
    pub chat_access: bool,
    /// "Answer approvals by voice".
    pub voice_approvals: bool,
    /// "Let Live move through Aiden".
    pub app_control: bool,
    /// Loading/saving disables the switches.
    pub disabled: bool,
    /// The phrase list disclosure is open.
    pub phrases_open: bool,
}

/// State for the chat access switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveChatAccessSettings {
    /// Switch checked.
    pub checked: bool,
    /// Disabled while loading/saving.
    pub disabled: bool,
}

/// State for the voice approvals settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveVoiceApprovalSettings {
    /// Switch checked.
    pub enabled: bool,
    /// Disabled while loading/saving.
    pub disabled: bool,
    /// Whether the phrase list is open.
    pub phrases_open: bool,
}

/// "English, Spanish … and Chinese".
#[must_use]
pub fn live_voice_language_list() -> String {
    let names: Vec<&str> = LIVE_VOICE_LANGUAGES.iter().map(|language| language.name).collect();
    if names.len() > 1 {
        format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
    } else {
        names.first().copied().unwrap_or("").to_owned()
    }
}

fn quoted(phrases: &[&str]) -> String {
    phrases.iter().map(|phrase| format!("“{phrase}”")).collect::<Vec<_>>().join(", ")
}

/// Builds the per-language phrase list elements.
pub fn phrase_rows(p: &Pal, t: &Type) -> Vec<El> {
    LIVE_VOICE_LANGUAGES
        .iter()
        .map(|language| {
            let allow = quoted(live_voice_phrases(language.code, LiveVoicePhraseKind::Allow));
            let deny = quoted(live_voice_phrases(language.code, LiveVoicePhraseKind::Deny));
            field(
                &format!("live-phrases-{}", language.code),
                language.name,
                None,
                col()
                    .gap(4.0)
                    .child(text(format!("Allow once: {allow}")).font(t.small).color(p.text2))
                    .child(text(format!("Deny: {deny}")).font(t.small).color(p.text2)),
                FieldLayout::Vertical,
                Chrome::Settings,
                p,
                t,
            )
        })
        .collect()
}

/// The "Chats" group: one switch for Live's chat tools.
pub fn live_chat_access_settings_view<S: 'static>(
    state: &LiveChatAccessSettings,
    access: impl Fn(&mut S) -> &mut LiveChatAccessSettings + Copy + 'static,
    on_change: impl Fn(&mut S, bool) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let checked = state.checked;
    let cb = on_change.clone();
    let toggle = switch(
        "live-chat-access-switch",
        "Let Live use the open chat",
        checked,
        move |s: &mut S| {
            let next = !access(s).checked;
            access(s).checked = next;
            cb(s, next);
        },
        p,
    );
    let control =
        if state.disabled { toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { toggle };
    field_set(
        "live-chat-access-group",
        "Chats",
        Some(
            "Live can read the chat on screen, send to it, stop it, open other chats and start new ones. Messages it sends show “By voice”.",
        ),
        vec![field(
            "live-chat-access-row",
            "Let Live use the open chat",
            None,
            control,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )],
        Chrome::Settings,
        p,
        t,
    )
}

/// The "Approvals" group with the phrase list disclosure.
pub fn live_voice_approval_settings_view<S: 'static>(
    state: &LiveVoiceApprovalSettings,
    access: impl Fn(&mut S) -> &mut LiveVoiceApprovalSettings + Copy + 'static,
    on_change: impl Fn(&mut S, bool) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let enabled = state.enabled;
    let cb = on_change.clone();
    let toggle = switch(
        "live-voice-approval-switch",
        "Answer approvals by voice",
        enabled,
        move |s: &mut S| {
            let next = !access(s).enabled;
            access(s).enabled = next;
            cb(s, next);
        },
        p,
    );
    let control =
        if state.disabled { toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { toggle };
    let description = format!(
        "When the chat on screen asks to run or change something, Live reads it out and you can say allow or deny. Voice allows once only; passwords, payments and similar requests still need a tap.\nWorks in {}.",
        live_voice_language_list()
    );
    let mut page = col().key("live-voice-approval-settings").child(field_set(
        "live-voice-approval-group",
        "Approvals",
        Some(&description),
        vec![field(
            "live-voice-approval-row",
            "Answer approvals by voice",
            None,
            control,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )],
        Chrome::Settings,
        p,
        t,
    ));
    if enabled {
        let open = state.phrases_open;
        let cb_open = on_change;
        let disclosure =
            Button::new("live-voice-phrases-toggle", "What to say — Allow and deny phrases in 11 languages")
                .variant(Variant::Transparent)
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| {
                    let next = !access(s).phrases_open;
                    access(s).phrases_open = next;
                    cb_open(s, enabled);
                })
                .build(p, t)
                .expanded(open);
        page = page.child(disclosure);
        if open {
            let mut list = col().key("live-voice-phrase-list").gap(8.0);
            for row in phrase_rows(p, t) {
                list = list.child(row);
            }
            page = page.child(list);
        }
    }
    page
}

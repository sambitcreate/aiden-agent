//! Aiden Live settings (`renderer/components/settings/live-chat-access-settings.tsx`,
//! `live-voice-approval-settings.tsx`).

use aiden_live::live_voice_phrases::{LIVE_VOICE_LANGUAGES, LiveVoicePhraseKind, live_voice_phrases};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{
    Chrome, DisclosureOpenState, DisclosureVariant, FieldLayout, SettingsDisclosureExtras, field, field_set,
    settings_disclosure, settings_disclosure_with,
};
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

/// One phrase line: the lead in primary ink, the phrases in secondary.
fn phrase_line(lead: &str, phrases: &[&str], p: &Pal, t: &Type) -> El {
    rune::rich(format!("{lead}{}", quoted(phrases)), vec![rune::Span::new(0, lead.len()).color(p.text)])
        .font(t.small)
        .color(p.text2)
        .wrap()
}

/// Builds the per-language phrase list elements.
pub fn phrase_rows(p: &Pal, t: &Type) -> Vec<El> {
    LIVE_VOICE_LANGUAGES
        .iter()
        .map(|language| {
            let allow = live_voice_phrases(language.code, LiveVoicePhraseKind::Allow);
            let deny = live_voice_phrases(language.code, LiveVoicePhraseKind::Deny);
            field(
                &format!("live-phrases-{}", language.code),
                language.name,
                None,
                col().gap(4.0).child(phrase_line("Allow once: ", allow, p, t)).child(phrase_line("Deny: ", deny, p, t)),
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

/// The "Approvals" group with the phrase list disclosure. `on_change` hears the switch's new
/// value, and the unchanged value when only the phrase list opened or closed.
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
        let list = phrase_rows(p, t).into_iter().fold(col().key("live-voice-phrase-list"), El::child);
        page = page.child(settings_disclosure(
            "live-voice-phrases-toggle",
            "What to say",
            Some(&format!("Allow and deny phrases in {} languages", LIVE_VOICE_LANGUAGES.len())),
            None,
            state.phrases_open,
            list,
            move |s: &mut S| {
                let next = !access(s).phrases_open;
                access(s).phrases_open = next;
                on_change(s, enabled);
            },
            Chrome::Settings,
            p,
            t,
        ));
    }
    page
}

// ---------------------------------------------------------------------------------------------
// Voice and look (Settings → Voice & Speech → Aiden Live → Voice and look)

use std::rc::Rc;

use aiden_live::aiden_live_settings::{AIDEN_LIVE_SPEEDS, AIDEN_LIVE_VOICES, AidenLiveRibbonColors};
use aiden_ui::activity_mark::{self, ActivityMark, MarkProps};
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use aiden_ui::motion::Motion;
use rune::{Tx, row};

use crate::live_guard::{LiveGuard, attach_guard};
use crate::live_preferences::LivePreferencesPatch;
use crate::live_ribbon::{ribbon_colors_label, speed_label};

/// Which voice-and-look select is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveVoiceAndLookSelect {
    /// The Live voice list.
    Voice,
    /// The speaking speed list.
    Speed,
    /// The ribbon colour list.
    RibbonColors,
}

/// State of the "Voice and look" group.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveVoiceAndLookSettings {
    /// Selected voice id.
    pub voice: String,
    /// Selected speed.
    pub speed: f64,
    /// Selected ribbon colours.
    pub ribbon_colors: AidenLiveRibbonColors,
    /// Disabled while loading/saving.
    pub disabled: bool,
    /// Open select menu.
    pub open: Option<LiveVoiceAndLookSelect>,
    /// Highlighted option.
    pub highlight: Option<usize>,
    /// Disclosure fold state (`#1136`).
    pub fold: DisclosureOpenState,
}

impl Default for LiveVoiceAndLookSettings {
    fn default() -> Self {
        Self {
            voice: aiden_live::aiden_live_settings::AIDEN_LIVE_DEFAULT_VOICE.to_owned(),
            speed: 1.0,
            ribbon_colors: AidenLiveRibbonColors::Spectrum,
            disabled: false,
            open: None,
            highlight: None,
            fold: DisclosureOpenState::default(),
        }
    }
}

impl LiveVoiceAndLookSettings {
    /// Builds the group state from preferences.
    pub fn from_preferences(preferences: &aiden_live::aiden_live_settings::AidenLivePreferences) -> Self {
        Self {
            voice: preferences.voice.clone(),
            speed: preferences.speed,
            ribbon_colors: preferences.ribbon_colors,
            ..Self::default()
        }
    }

    /// The voice trigger label: `Kore · Firm`.
    #[must_use]
    pub fn voice_label(&self) -> String {
        let character =
            AIDEN_LIVE_VOICES.iter().find(|(id, _)| *id == self.voice).map_or("", |(_, character)| *character);
        format!("{} · {character}", self.voice)
    }

    /// The speed trigger label (`1× (normal)` or `1.5×`).
    #[must_use]
    pub fn speed_label(&self) -> String {
        if (self.speed - 1.0).abs() < 1e-9 { "1× (normal)".to_owned() } else { speed_label(self.speed) }
    }

    /// The ribbon colours trigger label.
    #[must_use]
    pub fn ribbon_colors_label(&self) -> &'static str {
        ribbon_colors_label(self.ribbon_colors)
    }
}

/// `w-48`: the voice, speed and colour selects.
const SELECT_WIDTH: f32 = 192.0;
/// `w-56`: the audio device selects.
const DEVICE_SELECT_WIDTH: f32 = 224.0;

/// A select trigger at a fixed width that still gives way in a narrow column (`max-w-full`).
fn select_width(trigger: El, width: f32) -> El {
    trigger.w(width).min_w(0.0).shrink()
}

/// `SelectContent`: the option list scrolls past `max-h-72`.
fn select_list(list: El) -> El {
    list.max_h(288.0).scroll(rune::ScrollSpec::default())
}

fn voice_option_label(id: &str, character: &str) -> String {
    format!("{id} · {character}")
}

/// The "Voice and look" group (`AidenLiveVoiceAndLookFields`).
#[allow(clippy::too_many_arguments)]
pub fn aiden_live_voice_and_look_fields<S: 'static>(
    state: &LiveVoiceAndLookSettings,
    access: impl Fn(&mut S) -> &mut LiveVoiceAndLookSettings + Copy + 'static,
    on_change: impl Fn(&mut S, LivePreferencesPatch) + Clone + 'static,
    motion: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let voice_trigger = select_trigger::<S>(
        "live-voice-select",
        "Live voice",
        &state.voice_label(),
        state.open == Some(LiveVoiceAndLookSelect::Voice),
        (SelectSize::Small, state.disabled),
        move |s| {
            let st = access(s);
            st.open =
                if st.open == Some(LiveVoiceAndLookSelect::Voice) { None } else { Some(LiveVoiceAndLookSelect::Voice) };
            st.highlight = None;
        },
        p,
        t,
    );
    let mut voice_control = row().min_w(0.0).w_full().justify_end().child(select_width(voice_trigger, SELECT_WIDTH));
    if state.open == Some(LiveVoiceAndLookSelect::Voice) {
        let entries: Vec<MenuEntry> = AIDEN_LIVE_VOICES
            .iter()
            .map(|(id, character)| MenuEntry::Radio {
                item: MenuItem::new(id, &voice_option_label(id, character)),
                checked: *id == state.voice,
            })
            .collect();
        let choose = on_change.clone();
        voice_control = voice_control.child(select_list(menu::<S>(
            "live-voice-select-menu",
            "live-voice-select",
            &entries,
            state.highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut S, id: &str, _tx: &mut Tx| {
                    access(s).open = None;
                    choose(s, LivePreferencesPatch::voice(id.to_owned()));
                }),
                highlight: Rc::new(move |s: &mut S, row| access(s).highlight = row),
                dismiss: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).open = None),
            },
            motion,
            p,
            t,
        )));
    }

    let speed_trigger = select_trigger::<S>(
        "live-speed-select",
        "Live speaking speed",
        &state.speed_label(),
        state.open == Some(LiveVoiceAndLookSelect::Speed),
        (SelectSize::Small, state.disabled),
        move |s| {
            let st = access(s);
            st.open =
                if st.open == Some(LiveVoiceAndLookSelect::Speed) { None } else { Some(LiveVoiceAndLookSelect::Speed) };
            st.highlight = None;
        },
        p,
        t,
    );
    let mut speed_control = row().min_w(0.0).w_full().justify_end().child(select_width(speed_trigger, SELECT_WIDTH));
    if state.open == Some(LiveVoiceAndLookSelect::Speed) {
        let entries: Vec<MenuEntry> = AIDEN_LIVE_SPEEDS
            .iter()
            .enumerate()
            .map(|(index, speed)| {
                let label = if (*speed - 1.0).abs() < 1e-9 { "1× (normal)".to_owned() } else { speed_label(*speed) };
                MenuEntry::Radio {
                    item: MenuItem::new(&format!("speed-{index}"), &label),
                    checked: (state.speed - *speed).abs() < 1e-9,
                }
            })
            .collect();
        let choose = on_change.clone();
        speed_control = speed_control.child(select_list(menu::<S>(
            "live-speed-select-menu",
            "live-speed-select",
            &entries,
            state.highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut S, id: &str, _tx: &mut Tx| {
                    access(s).open = None;
                    if let Some(index) = id.strip_prefix("speed-").and_then(|i| i.parse::<usize>().ok())
                        && let Some(speed) = AIDEN_LIVE_SPEEDS.get(index)
                    {
                        choose(s, LivePreferencesPatch::speed(*speed));
                    }
                }),
                highlight: Rc::new(move |s: &mut S, row| access(s).highlight = row),
                dismiss: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).open = None),
            },
            motion,
            p,
            t,
        )));
    }

    let colors_trigger = select_trigger::<S>(
        "live-colors-select",
        "Live ribbon colours",
        state.ribbon_colors_label(),
        state.open == Some(LiveVoiceAndLookSelect::RibbonColors),
        (SelectSize::Small, state.disabled),
        move |s| {
            let st = access(s);
            st.open = if st.open == Some(LiveVoiceAndLookSelect::RibbonColors) {
                None
            } else {
                Some(LiveVoiceAndLookSelect::RibbonColors)
            };
            st.highlight = None;
        },
        p,
        t,
    );
    let mut colors_control = row().min_w(0.0).w_full().justify_end().child(select_width(colors_trigger, SELECT_WIDTH));
    if state.open == Some(LiveVoiceAndLookSelect::RibbonColors) {
        let entries: Vec<MenuEntry> = [AidenLiveRibbonColors::Spectrum, AidenLiveRibbonColors::Accent]
            .into_iter()
            .map(|colors| MenuEntry::Radio {
                item: MenuItem::new(
                    match colors {
                        AidenLiveRibbonColors::Spectrum => "spectrum",
                        AidenLiveRibbonColors::Accent => "accent",
                    },
                    ribbon_colors_label(colors),
                ),
                checked: state.ribbon_colors == colors,
            })
            .collect();
        let choose = on_change.clone();
        colors_control = colors_control.child(select_list(menu::<S>(
            "live-colors-select-menu",
            "live-colors-select",
            &entries,
            state.highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut S, id: &str, _tx: &mut Tx| {
                    access(s).open = None;
                    let colors =
                        if id == "accent" { AidenLiveRibbonColors::Accent } else { AidenLiveRibbonColors::Spectrum };
                    choose(s, LivePreferencesPatch::ribbon_colors(colors));
                }),
                highlight: Rc::new(move |s: &mut S, row| access(s).highlight = row),
                dismiss: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).open = None),
            },
            motion,
            p,
            t,
        )));
    }

    let rows = vec![
        field(
            "live-voice-row",
            "Voice",
            Some("How Live sounds. A new voice starts the next time you start Live."),
            voice_control,
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "live-speed-row",
            "Speaking speed",
            Some("How fast Live talks. Its voice keeps the same pitch."),
            speed_control,
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "live-colors-row",
            "Ribbon colours",
            Some("The colours of the moving ribbon while Live runs."),
            colors_control,
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ),
    ];
    let summary = format!("{} · {} · {}", state.voice, speed_label(state.speed), state.ribbon_colors_label());
    let open = state.fold.is_open(false, false);
    settings_disclosure(
        "live-voice-and-look",
        "Voice and look",
        Some(&summary),
        None,
        open,
        col().w_full().children(rows),
        move |s: &mut S| {
            access(s).fold.toggle(false, false);
        },
        Chrome::Settings,
        p,
        t,
    )
}

// ---------------------------------------------------------------------------------------------
// Availability switches

/// Switch patch for the availability group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AidenLiveSwitchPatch {
    /// `aidenLiveEnabled`.
    Enabled(bool),
    /// `aidenLiveButtonVisible`.
    ButtonVisible(bool),
}

/// The availability switches (`AidenLiveSwitches`).
pub fn aiden_live_switches_view<S: 'static>(
    enabled: bool,
    button_visible: bool,
    disabled: bool,
    access: impl Fn(&mut S) -> (&mut bool, &mut bool) + Copy + 'static,
    on_change: impl Fn(&mut S, AidenLiveSwitchPatch) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let toggle_enabled = {
        let on_change = on_change.clone();
        move |s: &mut S| {
            let (enabled, _) = access(s);
            let next = !*enabled;
            *enabled = next;
            on_change(s, AidenLiveSwitchPatch::Enabled(next));
        }
    };
    let control = switch("aiden-live-enabled-switch", "Aiden Live", enabled, toggle_enabled, p);
    let control =
        if disabled { control.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { control };
    let mut rows = vec![field(
        "aiden-live-enabled-row",
        "Aiden Live",
        Some("Turns voice and on-screen actions on or off."),
        control,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if enabled {
        let toggle_button = move |s: &mut S| {
            let (_, visible) = access(s);
            let next = !*visible;
            *visible = next;
            on_change(s, AidenLiveSwitchPatch::ButtonVisible(next));
        };
        let control =
            switch("aiden-live-button-switch", "Show Live in the send button", button_visible, toggle_button, p);
        let control =
            if disabled { control.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { control };
        rows.push(field(
            "aiden-live-button-row",
            "Show Live in the send button",
            Some("When the message box is empty, the send button starts Live. The shortcut still works when this is off."),
            control,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    field_set("aiden-live-availability", "Availability", None, rows, Chrome::Settings, p, t)
}

// ---------------------------------------------------------------------------------------------
// In Aiden: the app-control switch is the user's alone.

/// "Let Live move through Aiden".
pub const LIVE_APP_CONTROL_LABEL: &str = "Let Live move through Aiden";

/// The "In Aiden" group (`LiveAppControlSwitch`); the switch carries `data-live-guard="you"`.
pub fn live_app_control_switch_view<S: 'static>(
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, bool) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let cb = on_change;
    let toggle = switch(
        "aiden-live-app-control-switch",
        LIVE_APP_CONTROL_LABEL,
        checked,
        move |s: &mut S| {
            let next = !checked;
            cb(s, next);
        },
        p,
    );
    let toggle = attach_guard(toggle, LiveGuard::You);
    let toggle = if disabled { toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { toggle };
    field_set(
        "aiden-live-app-control-group",
        "In Aiden",
        Some(
            "Live can open pages, press buttons and fill in fields in this window. It asks you before deleting or signing out, and never answers approvals or touches keys.",
        ),
        vec![field(
            "aiden-live-app-control-row",
            LIVE_APP_CONTROL_LABEL,
            None,
            toggle,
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

// ---------------------------------------------------------------------------------------------
// Audio devices

/// The saved Live audio device choices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAudioDevices {
    /// Input (microphone) device id.
    pub input: String,
    /// Output (speaker) device id.
    pub output: String,
}

impl Default for LiveAudioDevices {
    fn default() -> Self {
        Self { input: "default".to_owned(), output: "default".to_owned() }
    }
}

/// One enumerated media device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAudioDevice {
    /// `audioinput` or `audiooutput`.
    pub kind: String,
    /// Device id.
    pub device_id: String,
    /// Display label.
    pub label: String,
}

/// The resolved display state for one audio direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAudioDeviceChoice {
    /// Trigger label.
    pub label: String,
    /// The saved choice is unavailable.
    pub missing: bool,
    /// Available devices (filtered).
    pub available: Vec<(String, String)>,
}

/// Resolves the options and label for an audio direction (`LiveAudioDeviceFields`).
#[must_use]
pub fn live_audio_device_choice(direction: &str, selected: &str, devices: &[LiveAudioDevice]) -> LiveAudioDeviceChoice {
    let noun = if direction == "input" { "Microphone" } else { "Speaker" };
    let available: Vec<(String, String)> = devices
        .iter()
        .filter(|device| {
            device.kind == format!("audio{direction}")
                && !device.device_id.is_empty()
                && !matches!(device.device_id.as_str(), "default" | "communications")
        })
        .enumerate()
        .map(|(index, device)| {
            // Names stay empty until the user allows the microphone, so the list numbers them.
            let label = if device.label.is_empty() { format!("{noun} {}", index + 1) } else { device.label.clone() };
            (device.device_id.clone(), label)
        })
        .collect();
    let found = available.iter().find(|(id, _)| id == selected).map(|(_, label)| label.clone());
    let missing = selected != "default" && found.is_none();
    let label = if selected == "default" {
        "System default".to_owned()
    } else {
        found.unwrap_or_else(|| "Selected device unavailable".to_owned())
    };
    LiveAudioDeviceChoice { label, missing, available }
}

/// State of the audio-devices group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveAudioSettingsState {
    /// Saved choices.
    pub value: LiveAudioDevices,
    /// Enumerated devices.
    pub devices: Vec<LiveAudioDevice>,
    /// AudioContext supports sink selection.
    pub output_supported: bool,
    /// A test sound is playing.
    pub testing: bool,
    /// Error shown in a red callout.
    pub error: Option<String>,
    /// Platform noun: "Mac" or "computer".
    pub computer_noun: String,
    /// Open audio device select (`input` or `output`).
    pub open: Option<String>,
    /// Highlighted audio option.
    pub highlight: Option<usize>,
}

impl Default for LiveAudioSettingsState {
    fn default() -> Self {
        Self {
            value: LiveAudioDevices::default(),
            devices: Vec::new(),
            output_supported: true,
            testing: false,
            error: None,
            computer_noun: "Mac".to_owned(),
            open: None,
            highlight: None,
        }
    }
}

/// The "Check audio" buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveAudioCheck {
    /// List the devices again.
    Refresh,
    /// Play the connection sound on the chosen speaker.
    TestSpeaker,
}

/// The audio device selects and check-audio row (`LiveAudioDeviceFields`).
#[allow(clippy::too_many_arguments)]
pub fn live_audio_device_fields<S: 'static>(
    state: &LiveAudioSettingsState,
    access: impl Fn(&mut S) -> &mut LiveAudioSettingsState + Copy + 'static,
    on_change: impl Fn(&mut S, LiveAudioDevices) + Clone + 'static,
    on_check: impl Fn(&mut S, LiveAudioCheck) + Clone + 'static,
    motion: &Motion,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let mut rows = Vec::new();
    for direction in ["input", "output"] {
        let selected = if direction == "input" { &state.value.input } else { &state.value.output };
        let choice = live_audio_device_choice(direction, selected, &state.devices);
        let aria = if direction == "input" { "Live input device" } else { "Live output device" };
        let open = state.open.as_deref() == Some(direction);
        let trigger = select_trigger::<S>(
            &format!("live-audio-{direction}-select"),
            aria,
            &choice.label,
            open,
            (SelectSize::Small, false),
            move |s| {
                let st = access(s);
                st.open = if st.open.as_deref() == Some(direction) { None } else { Some(direction.to_owned()) };
                st.highlight = None;
            },
            p,
            t,
        );
        let choose = on_change.clone();
        let mut control = row().min_w(0.0).w_full().justify_end().child(select_width(trigger, DEVICE_SELECT_WIDTH));
        if open {
            let entries: Vec<MenuEntry> = std::iter::once(("default".to_owned(), "System default".to_owned()))
                .chain(choice.missing.then(|| (selected.clone(), "Selected device unavailable".to_owned())))
                .chain(choice.available.iter().cloned())
                .map(|(id, label)| {
                    let checked = id == *selected;
                    let unavailable = (checked && choice.missing)
                        || (direction == "output" && !state.output_supported && id != "default");
                    MenuEntry::Radio { item: MenuItem::new(&id, &label).disabled(unavailable), checked }
                })
                .collect();
            control = control.child(select_list(menu::<S>(
                &format!("live-audio-{direction}-menu"),
                &format!("live-audio-{direction}-select"),
                &entries,
                state.highlight,
                MenuHandlers {
                    select: Rc::new(move |s: &mut S, id: &str, _tx: &mut Tx| {
                        access(s).open = None;
                        let mut next = access(s).value.clone();
                        if direction == "input" {
                            next.input = id.to_owned();
                        } else {
                            next.output = id.to_owned();
                        }
                        access(s).value = next.clone();
                        choose(s, next);
                    }),
                    highlight: Rc::new(move |s: &mut S, row| access(s).highlight = row),
                    dismiss: Box::new(move |s: &mut S, _tx: &mut Tx| access(s).open = None),
                },
                motion,
                p,
                t,
            )));
        }
        rows.push(field(
            &format!("live-audio-{direction}-row"),
            if direction == "input" { "Input device" } else { "Output device" },
            Some(if direction == "input" {
                "Microphone used for your voice."
            } else {
                "Speaker used for replies and start/stop sounds."
            }),
            control,
            FieldLayout::Split,
            Chrome::Settings,
            p,
            t,
        ));
    }
    let description = format!(
        "Saved on this {}. Changes apply the next time you start Live. Allow microphone access to see available device names.",
        state.computer_noun
    );
    let on_refresh = on_check.clone();
    let refresh = Button::<S>::new("live-audio-refresh", "Refresh devices")
        .variant(Variant::Filled)
        .size(Size::Small)
        .on_press(move |s: &mut S, _tx| on_refresh(s, LiveAudioCheck::Refresh))
        .build(p, t);
    let test = Button::<S>::new("live-audio-test", if state.testing { "Playing…" } else { "Test speaker" })
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(state.testing)
        .on_press(move |s: &mut S, _tx| on_check(s, LiveAudioCheck::TestSpeaker))
        .build(p, t);
    rows.push(field(
        "live-audio-check-row",
        "Check audio",
        Some(&description),
        row().gap(8.0).child(refresh).child(test),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));
    if !state.output_supported {
        rows.push(
            row()
                .px(aiden_theme::generated::SETTINGS.row_inset)
                .py(12.0)
                .child(text("This runtime supports system-default output only.").font(t.small).color(p.text2).wrap()),
        );
    }
    rows
}

// ---------------------------------------------------------------------------------------------
// The Aiden Live Settings page.

/// State of the Aiden Live Settings page (`gemini-live-settings.tsx`).
#[derive(Clone, Debug)]
pub struct AidenLiveSettingsPageState {
    /// `aidenLiveEnabled` (default true).
    pub enabled: bool,
    /// `aidenLiveButtonVisible` (default true).
    pub button_visible: bool,
    /// Loading or saving disables switches.
    pub disabled: bool,
    /// `capabilities.computerUse`.
    pub computer_use_supported: bool,
    /// `capabilities.geminiLive`.
    pub gemini_live_supported: bool,
    /// Linux has no app microphone permission.
    pub linux_microphone: bool,
    /// Live snapshot loaded (`live !== null`).
    pub live_loaded: bool,
    /// `live.available`.
    pub live_available: bool,
    /// `live.reason`.
    pub live_reason: String,
    /// `live.model`.
    pub live_model: Option<String>,
    /// Microphone permission snapshot (`None` = checking).
    pub microphone: Option<String>,
    /// Computer Use status.
    pub computer_use_ready: bool,
    /// Computer Use status loading.
    pub computer_use_checking: bool,
    /// Computer Use status detail (empty until the helper's status is known).
    pub computer_use_detail: String,
    /// Scheduled tasks on.
    pub scheduled_tasks_on: bool,
    /// Global shortcut active.
    pub shortcut_active: bool,
    /// Voice and look.
    pub voice_and_look: LiveVoiceAndLookSettings,
    /// Chats.
    pub chat_access: LiveChatAccessSettings,
    /// Approvals.
    pub voice_approvals: LiveVoiceApprovalSettings,
    /// In Aiden.
    pub app_control: bool,
    /// Audio devices.
    pub audio: LiveAudioSettingsState,
    /// Disclosure fold for "Live readiness" (`#1136`).
    pub readiness_fold: DisclosureOpenState,
    /// Disclosure fold for "Audio devices" (`#1136`).
    pub audio_fold: DisclosureOpenState,
}

impl Default for AidenLiveSettingsPageState {
    fn default() -> Self {
        Self {
            enabled: true,
            button_visible: true,
            disabled: false,
            computer_use_supported: false,
            gemini_live_supported: true,
            linux_microphone: false,
            live_loaded: false,
            live_available: false,
            live_reason: String::new(),
            live_model: None,
            microphone: None,
            computer_use_ready: false,
            computer_use_checking: false,
            computer_use_detail: String::new(),
            scheduled_tasks_on: true,
            shortcut_active: false,
            voice_and_look: LiveVoiceAndLookSettings::default(),
            chat_access: LiveChatAccessSettings { checked: true, disabled: false },
            voice_approvals: LiveVoiceApprovalSettings { enabled: true, disabled: false, phrases_open: false },
            app_control: true,
            audio: LiveAudioSettingsState::default(),
            readiness_fold: DisclosureOpenState::default(),
            audio_fold: DisclosureOpenState::default(),
        }
    }
}

/// Actions the page can take; hosts wire persistence/navigation here.
#[derive(Clone, Debug, PartialEq)]
pub enum AidenLiveSettingsAction {
    /// Toggle Aiden Live.
    SetEnabled(bool),
    /// Toggle Show Live in send button.
    SetButtonVisible(bool),
    /// Open a settings destination (`providers`, `computerUse`, `scheduledTasks`, `shortcut`).
    Navigate(String),
    /// Ask for microphone access.
    RequestMicrophone,
    /// Change voice/speed/colours.
    Preferences(LivePreferencesPatch),
    /// Change chat access.
    SetChatAccess(bool),
    /// Change voice approvals.
    SetVoiceApprovals(bool),
    /// Toggle the phrase list disclosure.
    TogglePhrases,
    /// Change app control.
    SetAppControl(bool),
    /// Refresh audio devices.
    RefreshAudio,
    /// Test the speaker.
    TestSpeaker,
    /// Change audio device selection.
    SetAudioDevices(LiveAudioDevices),
}

/// Renders the full Settings → Voice & Speech → Aiden Live page
/// (`gemini-live-settings.tsx` and its groups). The host mutates
/// [`AidenLiveSettingsPageState`] and persists in `on_action`.
pub fn aiden_live_settings_page<S: 'static>(
    state: &AidenLiveSettingsPageState,
    access: impl Fn(&mut S) -> &mut AidenLiveSettingsPageState + Copy + 'static,
    on_action: impl Fn(&mut S, AidenLiveSettingsAction) + Clone + 'static,
    motion: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    use aiden_ui::components::text::{BadgeColor, badge};
    // Each group carries its own `mb-7`, as the React page's do.
    let mut page = col().key("aiden-live-settings").w_full();
    let description = if state.computer_use_supported {
        "Speak naturally and let Aiden act on your screen during Live. Stop Live to end session access."
    } else {
        "Speak naturally with Aiden, and let it use your chats and move through Aiden during Live. Stop Live to end session access."
    };
    let live_ready = state.gemini_live_supported && state.live_available;
    // `AidenLiveMark`: both states rest on a still pose, so the page never animates it.
    let (mark, opacity) = if live_ready { (ActivityMark::HelixCalm, 0.82) } else { (ActivityMark::HelixFlat, 0.5) };
    let mark = activity_mark::view(MarkProps { mark, size: 56.0, active: false, level: None }, p.accent, true, 0.0);
    page = page.child(
        row()
            .key("aiden-live-callout")
            .items_center()
            .gap(12.0)
            .padding(12.0)
            .mb(28.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.well)
            .child(mark.opacity(opacity))
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        row()
                            .gap(8.0)
                            .items_center()
                            .child(text("Aiden Live").font(t.strong).color(p.text))
                            .child(badge("Beta", BadgeColor::Blue, false, p, t)),
                    )
                    .child(text(description).font(t.small).color(p.text2).wrap()),
            ),
    );
    // Availability.
    let switches_enabled = state.enabled;
    let switches_visible = state.button_visible;
    let toggle_enabled = {
        let on_action = on_action.clone();
        move |s: &mut S| {
            let next = !access(s).enabled;
            access(s).enabled = next;
            on_action(s, AidenLiveSettingsAction::SetEnabled(next));
        }
    };
    let enabled_control = switch("aiden-live-enabled-switch", "Aiden Live", switches_enabled, toggle_enabled, p);
    let enabled_control = if state.disabled {
        enabled_control.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY)
    } else {
        enabled_control
    };
    let mut availability = vec![field(
        "aiden-live-enabled-row",
        "Aiden Live",
        Some("Turns voice and on-screen actions on or off."),
        enabled_control,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if switches_enabled {
        let toggle_visible = {
            let on_action = on_action.clone();
            move |s: &mut S| {
                let next = !access(s).button_visible;
                access(s).button_visible = next;
                on_action(s, AidenLiveSettingsAction::SetButtonVisible(next));
            }
        };
        let control =
            switch("aiden-live-button-switch", "Show Live in the send button", switches_visible, toggle_visible, p);
        let control = if state.disabled {
            control.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY)
        } else {
            control
        };
        availability.push(field(
            "aiden-live-button-row",
            "Show Live in the send button",
            Some("When the message box is empty, the send button starts Live. The shortcut still works when this is off."),
            control,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    page = page.child(field_set("aiden-live-availability", "Availability", None, availability, Chrome::Settings, p, t));
    if !switches_enabled {
        return page;
    }
    // Live readiness.
    let live_badge = if !state.live_loaded {
        badge("Checking…", BadgeColor::Gray, false, p, t)
    } else if live_ready {
        badge("Ready", BadgeColor::Green, false, p, t)
    } else {
        badge("Needs attention", BadgeColor::Red, false, p, t)
    };
    let manage = {
        let on_action = on_action.clone();
        Button::new("aiden-live-manage-providers", "Manage")
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::SERVER)
            .on_press(move |s: &mut S, _tx| on_action(s, AidenLiveSettingsAction::Navigate("providers".to_owned())))
            .build(p, t)
    };
    let model_description = if state.live_reason == "available" {
        format!("Using {}.", state.live_model.as_deref().unwrap_or("Google Gemini"))
    } else {
        "Connect a Google API key and choose an approved Live model.".to_owned()
    };
    let mut readiness = vec![field(
        "aiden-live-model-row",
        "Google Live model",
        Some(&model_description),
        row().gap(8.0).items_center().child(live_badge).child(manage),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if state.linux_microphone {
        readiness.push(field(
            "aiden-live-microphone-row",
            "Microphone",
            Some("Linux doesn’t ask apps for microphone permission. Used only while a Live session is open."),
            badge("Ready", BadgeColor::Green, false, p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    } else {
        let mic_ready = state.microphone.as_deref() == Some("granted");
        let mic_badge = if state.microphone.is_none() {
            badge("Checking…", BadgeColor::Gray, false, p, t)
        } else if mic_ready {
            badge("Ready", BadgeColor::Green, false, p, t)
        } else if state.microphone.as_deref() == Some("unknown") {
            badge("Not checked", BadgeColor::Gray, false, p, t)
        } else {
            badge("Needs attention", BadgeColor::Red, false, p, t)
        };
        let mut mic_trailing = row().gap(8.0).items_center().child(mic_badge);
        if !mic_ready {
            let on_action = on_action.clone();
            let allow = Button::new("aiden-live-allow-microphone", "Allow")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::MIC)
                .on_press(move |s: &mut S, _tx| on_action(s, AidenLiveSettingsAction::RequestMicrophone))
                .build(p, t);
            mic_trailing = mic_trailing.child(allow);
        }
        readiness.push(field(
            "aiden-live-microphone-row",
            "Microphone",
            Some("Used only while a Live session is open."),
            mic_trailing,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    if state.computer_use_supported {
        let cu_badge = if state.computer_use_checking {
            badge("Checking…", BadgeColor::Gray, false, p, t)
        } else if state.computer_use_ready {
            badge("Ready", BadgeColor::Green, false, p, t)
        } else {
            badge("Needs attention", BadgeColor::Red, false, p, t)
        };
        let cu_manage = {
            let on_action = on_action.clone();
            Button::new("aiden-live-manage-computer-use", "Manage")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::MOUSE_POINTER_2)
                .on_press(move |s: &mut S, _tx| {
                    on_action(s, AidenLiveSettingsAction::Navigate("computerUse".to_owned()))
                })
                .build(p, t)
        };
        let detail = if state.computer_use_detail.is_empty() {
            "Checking the signed Computer Use helper."
        } else {
            state.computer_use_detail.as_str()
        };
        let detail = format!("Optional, to let Live use other apps. {detail}");
        readiness.push(field(
            "aiden-live-screen-accessibility-row",
            "Screen and Accessibility",
            Some(&detail),
            row().gap(8.0).items_center().child(cu_badge).child(cu_manage),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    let mic_ok = state.linux_microphone || state.microphone.as_deref() == Some("granted");
    let mic_checking = !state.linux_microphone && state.microphone.is_none();
    let cu_missing = state.computer_use_supported && !state.computer_use_checking && !state.computer_use_ready;
    let readiness_missing = (state.live_loaded && !live_ready) || (!mic_checking && !mic_ok) || cu_missing;
    let readiness_checking = !readiness_missing && (!state.live_loaded || mic_checking || state.computer_use_checking);
    let readiness_badge = if readiness_missing {
        ("Needs attention", BadgeColor::Red)
    } else if readiness_checking {
        ("Checking…", BadgeColor::Gray)
    } else {
        ("Ready", BadgeColor::Green)
    };
    let readiness_summary = if readiness_missing {
        "Check the items below before starting Live"
    } else if readiness_checking {
        "Checking model and permissions…"
    } else {
        "Model and microphone ready"
    };
    let readiness_open = state.readiness_fold.is_open(readiness_missing, true);
    page = page.child(settings_disclosure(
        "aiden-live-readiness",
        "Live readiness",
        Some(readiness_summary),
        Some(readiness_badge),
        readiness_open,
        col().w_full().children(readiness),
        move |s: &mut S| {
            access(s).readiness_fold.toggle(readiness_missing, true);
        },
        Chrome::Settings,
        p,
        t,
    ));

    // Audio devices (`#1136`: folded unless an audio issue needs attention).
    let audio_rows = live_audio_device_fields::<S>(
        &state.audio,
        move |s: &mut S| &mut access(s).audio,
        {
            let on_action = on_action.clone();
            move |s: &mut S, next| {
                access(s).audio_fold.set_open(true);
                on_action(s, AidenLiveSettingsAction::SetAudioDevices(next));
            }
        },
        {
            let on_action = on_action.clone();
            move |s: &mut S, check| {
                on_action(
                    s,
                    match check {
                        LiveAudioCheck::Refresh => AidenLiveSettingsAction::RefreshAudio,
                        LiveAudioCheck::TestSpeaker => AidenLiveSettingsAction::TestSpeaker,
                    },
                );
            }
        },
        motion,
        p,
        t,
    );
    let input_info = live_audio_device_choice("input", &state.audio.value.input, &state.audio.devices);
    let output_info = live_audio_device_choice("output", &state.audio.value.output, &state.audio.devices);
    let output_unsupported = !state.audio.output_supported && state.audio.value.output != "default";
    let audio_issue = state.audio.error.is_some() || output_unsupported || input_info.missing || output_info.missing;
    let audio_summary = format!(
        "Input: {} · Output: {}",
        input_info.label,
        if output_unsupported { "System default only" } else { &output_info.label }
    );
    let audio_open = state.audio_fold.is_open(audio_issue, true);
    page = page.child(settings_disclosure(
        "live-audio-group",
        "Audio devices",
        Some(&audio_summary),
        audio_issue.then_some(("Needs attention", BadgeColor::Red)),
        audio_open,
        col().w_full().children(audio_rows),
        move |s: &mut S| {
            access(s).audio_fold.toggle(audio_issue, true);
        },
        Chrome::Settings,
        p,
        t,
    ));
    if let Some(error) = &state.audio.error {
        let red = p.status(aiden_ui::pal::Tone::Red);
        page = page.child(
            col()
                .key("live-audio-error")
                .role("alert")
                .mb(28.0)
                .padding(12.0)
                .radius(aiden_theme::generated::RADII.card)
                .fill(red.surface)
                .child(text(error.clone()).font(t.small).color(red.ink)),
        );
    }
    // Voice and look (`#1136`: folded behind SettingsDisclosure).
    page = page.child(aiden_live_voice_and_look_fields::<S>(
        &state.voice_and_look,
        move |s: &mut S| &mut access(s).voice_and_look,
        {
            let on_action = on_action.clone();
            move |s: &mut S, patch| on_action(s, AidenLiveSettingsAction::Preferences(patch))
        },
        motion,
        p,
        t,
    ));
    // Permissions (`#1136`: consolidated Chats, Approvals + What to say, and In Aiden).
    let chat_sw = {
        let on_action = on_action.clone();
        let sw = switch(
            "live-chat-access-switch",
            "Let Live use the open chat",
            state.chat_access.checked,
            move |s: &mut S| {
                let next = !access(s).chat_access.checked;
                access(s).chat_access.checked = next;
                on_action(s, AidenLiveSettingsAction::SetChatAccess(next));
            },
            p,
        );
        if state.chat_access.disabled { sw.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { sw }
    };
    let voice_ap_sw = {
        let on_action = on_action.clone();
        let sw = switch(
            "live-voice-approval-switch",
            "Answer approvals by voice",
            state.voice_approvals.enabled,
            move |s: &mut S| {
                let next = !access(s).voice_approvals.enabled;
                access(s).voice_approvals.enabled = next;
                on_action(s, AidenLiveSettingsAction::SetVoiceApprovals(next));
            },
            p,
        );
        if state.voice_approvals.disabled {
            sw.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY)
        } else {
            sw
        }
    };
    let app_ctrl_sw = {
        let on_action = on_action.clone();
        let sw = attach_guard(
            switch(
                "aiden-live-app-control-switch",
                LIVE_APP_CONTROL_LABEL,
                state.app_control,
                move |s: &mut S| {
                    let next = !access(s).app_control;
                    access(s).app_control = next;
                    on_action(s, AidenLiveSettingsAction::SetAppControl(next));
                },
                p,
            ),
            LiveGuard::You,
        );
        if state.disabled { sw.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { sw }
    };
    let approval_desc = format!(
        "When the chat on screen asks to run or change something, Live reads it out and you can say allow or deny. Voice allows once only; passwords, payments and similar requests still need a tap. Works in {}.",
        live_voice_language_list()
    );
    let mut permission_rows = vec![
        field(
            "live-chat-access-row",
            "Let Live use the open chat",
            Some(
                "Live can read the chat on screen, send to it, stop it, open other chats and start new ones. Messages it sends show “By voice”.",
            ),
            chat_sw,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "live-voice-approval-row",
            "Answer approvals by voice",
            Some(&approval_desc),
            voice_ap_sw,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
    ];
    if state.voice_approvals.enabled {
        let on_phrases = on_action.clone();
        let list = phrase_rows(p, t).into_iter().fold(col().key("live-voice-phrase-list"), El::child);
        permission_rows.push(settings_disclosure_with(
            "live-voice-phrases-toggle",
            "What to say",
            Some(&format!("Allow and deny phrases in {} languages", LIVE_VOICE_LANGUAGES.len())),
            None,
            SettingsDisclosureExtras { variant: DisclosureVariant::Inset, ..Default::default() },
            state.voice_approvals.phrases_open,
            list,
            move |s: &mut S| {
                let next = !access(s).voice_approvals.phrases_open;
                access(s).voice_approvals.phrases_open = next;
                on_phrases(s, AidenLiveSettingsAction::TogglePhrases);
            },
            Chrome::Settings,
            p,
            t,
        ));
    }
    permission_rows.push(field(
        "aiden-live-app-control-row",
        LIVE_APP_CONTROL_LABEL,
        Some("Live can look at Aiden’s window, open chats and settings, and flip safe appearance options. Your keys, approvals and connected apps stay yours."),
        app_ctrl_sw,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    ));
    page =
        page.child(field_set("aiden-live-permissions", "Permissions", None, permission_rows, Chrome::Settings, p, t));
    // Actions.
    let scheduled_badge = if state.scheduled_tasks_on {
        badge("On", BadgeColor::Green, false, p, t)
    } else {
        badge("Off", BadgeColor::Gray, false, p, t)
    };
    let review = {
        let on_action = on_action.clone();
        Button::new("aiden-live-review-scheduled", "Review")
            .variant(Variant::Filled)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::CLOCK_3)
            .on_press(move |s: &mut S, _tx| {
                on_action(s, AidenLiveSettingsAction::Navigate("scheduledTasks".to_owned()))
            })
            .build(p, t)
    };
    let (shortcut_icon, tone) = if state.shortcut_active {
        (&aiden_icons::lucide::CIRCLE_CHECK, aiden_ui::pal::Tone::Green)
    } else {
        (&aiden_icons::lucide::TRIANGLE_ALERT, aiden_ui::pal::Tone::Warning)
    };
    let shortcut_icon = rune::icon(shortcut_icon, 16.0).color(p.status(tone).ink);
    let shortcut_badge = if state.shortcut_active {
        badge("Active", BadgeColor::Gray, false, p, t)
    } else {
        badge("Not active", BadgeColor::Gray, false, p, t)
    };
    let shortcut_manage = {
        let on_action = on_action.clone();
        Button::new("aiden-live-manage-shortcut", "Manage")
            .variant(Variant::Filled)
            .size(Size::Small)
            .on_press(move |s: &mut S, _tx| on_action(s, AidenLiveSettingsAction::Navigate("shortcut".to_owned())))
            .build(p, t)
    };
    let actions = vec![
        field(
            "aiden-live-scheduled-row",
            "Scheduled tasks",
            Some("Create or review one-time and recurring work through Aiden’s existing scheduled-task interface."),
            row().gap(8.0).items_center().child(scheduled_badge).child(review),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        field(
            "aiden-live-shortcut-row",
            "Global shortcut",
            Some("The Aiden shortcut now opens setup, starts Live, or reveals the active Live controls."),
            row().gap(8.0).items_center().child(shortcut_icon).child(shortcut_badge).child(shortcut_manage),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
    ];
    page = page.child(field_set("aiden-live-actions", "Actions", None, actions, Chrome::Settings, p, t));
    page
}

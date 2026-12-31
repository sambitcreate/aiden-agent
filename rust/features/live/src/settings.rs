//! Settings → Voice & Speech → Aiden Live (`gemini-live-settings.tsx`), with its audio devices
//! (`live-audio-settings.tsx`) and "Voice and look" (`aiden-live-voice-settings.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{
    Chrome, DisclosureOpenState, FieldLayout, field, field_rows, field_set, settings_disclosure,
};
use aiden_ui::{Pal, Type};
use rune::{El, col, text};

use crate::settings_fields::{
    AidenLiveSwitchPatch, aiden_live_switches, live_app_control_field, live_chat_access_field,
    live_voice_approval_field, live_voice_phrase_list,
};

/// Settings → Aiden Live preferences shown on the page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AidenLiveSettings {
    /// "Let Live use the open chat".
    pub chat_access: bool,
    /// "Answer approvals by voice".
    pub voice_approvals: bool,
    /// "Let Live move through Aiden".
    pub app_control: bool,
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
            .map(|(id, character)| MenuEntry::Option {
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
                MenuEntry::Option {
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
            .map(|colors| MenuEntry::Option {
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
        col().w_full().children(field_rows(rows, p)),
        move |s: &mut S| {
            access(s).fold.toggle(false, false);
        },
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

const GENERIC_DEVICE_IDS: [&str; 2] = ["default", "communications"];

fn identifiable(device: &LiveAudioDevice) -> bool {
    matches!(device.kind.as_str(), "audioinput" | "audiooutput")
        && !device.device_id.is_empty()
        && !GENERIC_DEVICE_IDS.contains(&device.device_id.as_str())
}

/// `describeAudioDevice`: the options and label for one direction. `None` devices are still being
/// listed; a list that names none is unknown rather than proof that a saved choice is gone.
#[must_use]
pub fn live_audio_device_choice(
    direction: &str,
    selected: &str,
    devices: Option<&[LiveAudioDevice]>,
) -> LiveAudioDeviceChoice {
    let unlisted = |saved: &str| LiveAudioDeviceChoice {
        label: if selected == "default" { "System default" } else { saved }.to_owned(),
        missing: false,
        available: Vec::new(),
    };
    let Some(devices) = devices else { return unlisted("Checking device…") };
    if !devices.iter().any(identifiable) {
        return unlisted("Saved device");
    }
    let noun = if direction == "input" { "Microphone" } else { "Speaker" };
    let available: Vec<(String, String)> = devices
        .iter()
        .filter(|device| device.kind == format!("audio{direction}") && identifiable(device))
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
    /// Enumerated devices; `None` until the first listing answers.
    pub devices: Option<Vec<LiveAudioDevice>>,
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
            devices: None,
            output_supported: true,
            testing: false,
            error: None,
            computer_noun: "Mac".to_owned(),
            open: None,
            highlight: None,
        }
    }
}

impl LiveAudioSettingsState {
    fn output_unsupported(&self) -> bool {
        !self.output_supported && self.value.output != "default"
    }

    /// What one direction's select shows.
    #[must_use]
    pub fn choice(&self, direction: &str) -> LiveAudioDeviceChoice {
        let output = direction == "output";
        let selected = if output { &self.value.output } else { &self.value.input };
        let mut choice = live_audio_device_choice(direction, selected, self.devices.as_deref());
        if output && self.output_unsupported() {
            "System default only".clone_into(&mut choice.label);
        }
        choice
    }

    /// `hasIssue`: something here needs the user, so the group opens by itself.
    #[must_use]
    pub fn needs_attention(&self) -> bool {
        self.error.is_some()
            || self.output_unsupported()
            || self.choice("input").missing
            || self.choice("output").missing
    }

    /// `deviceListLimited`: devices were listed, but none can be told apart.
    fn list_limited(&self) -> bool {
        self.devices.as_ref().is_some_and(|devices| !devices.iter().any(identifiable))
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
        let choice = state.choice(direction);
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
        )
        // The trigger clips a long device name; its tooltip shows all of it.
        .help(choice.label.clone());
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
                    MenuEntry::Option { item: MenuItem::new(&id, &label).disabled(unavailable), checked }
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
    let note = |copy: &'static str| {
        row()
            .px(aiden_theme::generated::SETTINGS.row_inset)
            .pb(12.0)
            .child(text(copy).font(t.small).color(p.text2).min_w(0.0).wrap())
    };
    if !state.output_supported {
        rows.push(note("This runtime supports system-default output only."));
    }
    if state.list_limited() && state.error.is_none() {
        rows.push(note(
            "Device names aren’t available. Allow microphone access, then refresh to check the saved devices.",
        ));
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
    /// "Let Live use the open chat".
    pub chat_access: bool,
    /// "Answer approvals by voice".
    pub voice_approvals: bool,
    /// "Let Live move through Aiden".
    pub app_control: bool,
    /// Disclosure fold for "What to say".
    pub phrases_fold: DisclosureOpenState,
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
            chat_access: true,
            voice_approvals: true,
            app_control: true,
            phrases_fold: DisclosureOpenState::default(),
            audio: LiveAudioSettingsState::default(),
            readiness_fold: DisclosureOpenState::default(),
            audio_fold: DisclosureOpenState::default(),
        }
    }
}

impl AidenLiveSettingsPageState {
    /// Lets the folds that need attention open by themselves (`defaultOpen`); one that opened
    /// stays open when the need passes. The host calls this whenever it refreshes the state.
    pub fn sync_folds(&mut self) {
        self.readiness_fold.sync_default(self.readiness().needs_attention, false);
        self.audio_fold.sync_default(self.audio.needs_attention(), false);
        if !self.voice_approvals {
            self.phrases_fold.reset();
        }
    }

    /// Folds everything again, as a page opened afresh is.
    pub fn reset_folds(&mut self) {
        self.readiness_fold.reset();
        self.audio_fold.reset();
        self.phrases_fold.reset();
        self.voice_and_look.fold.reset();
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
    /// Change app control.
    SetAppControl(bool),
    /// Refresh audio devices.
    RefreshAudio,
    /// Test the speaker.
    TestSpeaker,
    /// Change audio device selection.
    SetAudioDevices(LiveAudioDevices),
}

/// A switch's callback that reports `action` with the value the user asked for.
fn report<S: 'static>(
    on_action: &(impl Fn(&mut S, AidenLiveSettingsAction) + Clone + 'static),
    action: fn(bool) -> AidenLiveSettingsAction,
) -> impl Fn(&mut S, bool) + 'static {
    let on_action = on_action.clone();
    move |s: &mut S, on| on_action(s, action(on))
}

/// Renders the full Settings → Voice & Speech → Aiden Live page
/// (`gemini-live-settings.tsx` and its groups). The host persists in `on_action`, and draws
/// `save_banner` from the page's failed saves.
pub fn aiden_live_settings_page<S: 'static>(
    state: &AidenLiveSettingsPageState,
    access: impl Fn(&mut S) -> &mut AidenLiveSettingsPageState + Copy + 'static,
    on_action: impl Fn(&mut S, AidenLiveSettingsAction) + Clone + 'static,
    save_banner: Option<El>,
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
    let readiness = state.readiness();
    let live_ready = state.live_ready();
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
    page = page.children(save_banner).child(aiden_live_switches(
        state.enabled,
        state.button_visible,
        state.disabled,
        {
            let on_action = on_action.clone();
            move |s: &mut S, patch| {
                on_action(
                    s,
                    match patch {
                        AidenLiveSwitchPatch::Enabled(on) => AidenLiveSettingsAction::SetEnabled(on),
                        AidenLiveSwitchPatch::ButtonVisible(on) => AidenLiveSettingsAction::SetButtonVisible(on),
                    },
                );
            }
        },
        p,
        t,
    ));
    if !state.enabled {
        return page;
    }
    // Live readiness.
    let manage = {
        let on_action = on_action.clone();
        Button::new("aiden-live-manage-providers", "Manage")
            .aria_label("Manage Google Live model")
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
    let mut readiness_rows = vec![field(
        "aiden-live-model-row",
        "Google Live model",
        Some(&model_description),
        row().gap(8.0).items_center().child(readiness.model.view(p, t)).child(manage),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if state.linux_microphone {
        readiness_rows.push(field(
            "aiden-live-microphone-row",
            "Microphone",
            Some("Linux doesn’t ask apps for microphone permission. Used only while a Live session is open."),
            readiness.microphone.view(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    } else {
        let allow = {
            let on_action = on_action.clone();
            Button::new("aiden-live-allow-microphone", "Allow")
                .variant(Variant::Filled)
                .size(Size::Small)
                .icon(&aiden_icons::lucide::MIC)
                .on_press(move |s: &mut S, _tx| on_action(s, AidenLiveSettingsAction::RequestMicrophone))
                .build(p, t)
        };
        let mic_trailing = row().gap(8.0).items_center().child(readiness.microphone.view(p, t)).child(allow);
        readiness_rows.push(field(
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
        let cu_manage = {
            let on_action = on_action.clone();
            Button::new("aiden-live-manage-computer-use", "Manage")
                .aria_label("Manage Screen and Accessibility")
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
        readiness_rows.push(field(
            "aiden-live-screen-accessibility-row",
            "Screen and Accessibility",
            Some(&detail),
            row().gap(8.0).items_center().child(readiness.screen.view(p, t)).child(cu_manage),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    let needs_attention = readiness.needs_attention;
    page = page.child(settings_disclosure(
        "aiden-live-readiness",
        "Live readiness",
        Some(&readiness.summary),
        Some(readiness.overall.badge()),
        state.readiness_fold.is_open(needs_attention, false),
        col().w_full().children(field_rows(readiness_rows, p)),
        move |s: &mut S| {
            access(s).readiness_fold.toggle(needs_attention, false);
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
            move |s: &mut S, next| on_action(s, AidenLiveSettingsAction::SetAudioDevices(next))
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
    let audio_issue = state.audio.needs_attention();
    let audio_summary =
        format!("Input: {} · Output: {}", state.audio.choice("input").label, state.audio.choice("output").label);
    page = page.child(settings_disclosure(
        "live-audio-group",
        "Audio devices",
        Some(&audio_summary),
        audio_issue.then_some(("Needs attention", BadgeColor::Red)),
        state.audio_fold.is_open(audio_issue, false),
        col().w_full().children(field_rows(audio_rows, p)),
        move |s: &mut S| {
            access(s).audio_fold.toggle(audio_issue, false);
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
    // Permissions: each waits for its save (`useSettingsSave({ optimistic: false })`).
    let permissions = vec![
        live_chat_access_field(
            state.chat_access,
            state.disabled,
            report(&on_action, AidenLiveSettingsAction::SetChatAccess),
            p,
            t,
        ),
        live_voice_approval_field(
            state.voice_approvals,
            state.disabled,
            report(&on_action, AidenLiveSettingsAction::SetVoiceApprovals),
            p,
            t,
        ),
        live_app_control_field(
            state.app_control,
            state.disabled,
            report(&on_action, AidenLiveSettingsAction::SetAppControl),
            p,
            t,
        ),
    ];
    page = page.child(field_set("aiden-live-permissions", "Permissions", None, permissions, Chrome::Settings, p, t));
    if state.voice_approvals {
        page =
            page.child(live_voice_phrase_list(state.phrases_fold, move |s: &mut S| &mut access(s).phrases_fold, p, t));
    }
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
            .aria_label("Manage Global shortcut")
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

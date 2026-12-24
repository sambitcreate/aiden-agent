//! The rows of Settings → Aiden Live that carry their own rules: the on/off switches, readiness,
//! and the permissions (`gemini-live-settings.tsx`, `live-chat-access-settings.tsx`,
//! `live-voice-approval-settings.tsx`, `live-app-control-settings.tsx`).

use aiden_live::live_voice_phrases::{LIVE_VOICE_LANGUAGES, LiveVoicePhraseKind, live_voice_phrases};
use aiden_ui::components::controls::switch;
use aiden_ui::components::settings::{Chrome, DisclosureOpenState, FieldLayout, field, field_set, settings_disclosure};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Pal, Type};
use rune::{El, col};

use crate::live_guard::{LiveGuard, attach_guard};
use crate::settings::AidenLiveSettingsPageState;

/// `StateBadge`: what one requirement shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveCheck {
    /// Not answered yet.
    Checking,
    /// Met.
    Ready,
    /// The host can't report this state until it's asked, so nothing is known to be wrong.
    Unknown,
    /// Not met.
    NeedsAttention,
}

impl LiveCheck {
    fn resolve(checking: bool, ready: bool, unknown: bool) -> Self {
        match (checking, ready, unknown) {
            (true, ..) => Self::Checking,
            (_, true, _) => Self::Ready,
            (_, _, true) => Self::Unknown,
            _ => Self::NeedsAttention,
        }
    }

    /// The badge's label and colour.
    #[must_use]
    pub const fn badge(self) -> (&'static str, BadgeColor) {
        match self {
            Self::Checking => ("Checking…", BadgeColor::Gray),
            Self::Ready => ("Ready", BadgeColor::Green),
            Self::Unknown => ("Not checked", BadgeColor::Gray),
            Self::NeedsAttention => ("Needs attention", BadgeColor::Red),
        }
    }

    pub(crate) fn view(self, p: &Pal, t: &Type) -> El {
        let (label, color) = self.badge();
        badge(label, color, false, p, t)
    }
}

/// What "Live readiness" says while folded. Computer Use is optional, so it never asks for
/// attention here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveReadiness {
    /// The Google Live model's row.
    pub model: LiveCheck,
    /// The microphone's row.
    pub microphone: LiveCheck,
    /// The Screen and Accessibility row.
    pub screen: LiveCheck,
    /// The fold's own badge.
    pub overall: LiveCheck,
    /// The fold's summary.
    pub summary: String,
    /// `readinessNeedsAttention`: the fold opens by itself.
    pub needs_attention: bool,
}

impl AidenLiveSettingsPageState {
    /// `capabilities.geminiLive && live?.available === true`.
    #[must_use]
    pub const fn live_ready(&self) -> bool {
        self.gemini_live_supported && self.live_available
    }

    /// The readiness of everything Live needs.
    #[must_use]
    pub fn readiness(&self) -> LiveReadiness {
        let microphone = self.microphone.as_deref();
        let live_ready = self.live_ready();
        let live_checking = !self.live_loaded;
        // Linux has no app microphone permission to read or request.
        let mic_ready = self.linux_microphone || microphone == Some("granted");
        let mic_checking = !self.linux_microphone && microphone.is_none();
        let mic_unknown = !self.linux_microphone && microphone == Some("unknown");
        let checking = live_checking || mic_checking;
        let summary = if checking {
            "Checking Google Live model and microphone…".to_owned()
        } else {
            let model = if live_ready {
                self.live_model.as_deref().unwrap_or("Google Gemini")
            } else {
                "Google Live model needed"
            };
            let mic = if mic_ready {
                "Microphone ready"
            } else if mic_unknown {
                "Microphone not checked"
            } else {
                "Microphone needs attention"
            };
            let mut parts = vec![model, mic];
            if self.computer_use_supported {
                parts.push(if self.computer_use_ready { "Screen access ready" } else { "Screen access optional" });
            }
            parts.join(" · ")
        };
        LiveReadiness {
            model: LiveCheck::resolve(live_checking, live_ready, false),
            microphone: LiveCheck::resolve(mic_checking, mic_ready, mic_unknown),
            screen: LiveCheck::resolve(self.computer_use_checking, self.computer_use_ready, false),
            overall: LiveCheck::resolve(checking, live_ready && mic_ready, live_ready && mic_unknown),
            summary,
            needs_attention: (!live_checking && !live_ready) || (!mic_checking && !mic_ready),
        }
    }
}

/// A Live switch: it shows what is saved, and `on_change` hears what the user asked for.
fn live_switch<S: 'static>(
    key: &'static str,
    label: &str,
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, bool) + 'static,
    p: &Pal,
) -> El {
    let toggle = switch(key, label, checked, move |s: &mut S| on_change(s, !checked), p);
    if disabled { toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY) } else { toggle }
}

/// Switch patch for the availability group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AidenLiveSwitchPatch {
    /// `aidenLiveEnabled`.
    Enabled(bool),
    /// `aidenLiveButtonVisible`.
    ButtonVisible(bool),
}

/// The on/off switches (`AidenLiveSwitches`). "Show Live in the send button" exists only while
/// Live is on.
pub fn aiden_live_switches<S: 'static>(
    enabled: bool,
    button_visible: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, AidenLiveSwitchPatch) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let on_enabled = on_change.clone();
    let mut rows = vec![field(
        "aiden-live-enabled-row",
        "Aiden Live",
        Some("Turns voice and on-screen actions on or off."),
        live_switch(
            "aiden-live-enabled-switch",
            "Aiden Live",
            enabled,
            disabled,
            move |s: &mut S, on| on_enabled(s, AidenLiveSwitchPatch::Enabled(on)),
            p,
        ),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if enabled {
        rows.push(field(
            "aiden-live-button-row",
            "Show Live in the send button",
            Some("When the message box is empty, the send button starts Live. The shortcut still works when this is off."),
            live_switch(
                "aiden-live-button-switch",
                "Show Live in the send button",
                button_visible,
                disabled,
                move |s: &mut S, on| on_change(s, AidenLiveSwitchPatch::ButtonVisible(on)),
                p,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    field_set("aiden-live-availability", "Availability", None, rows, Chrome::Settings, p, t)
}

/// `LiveChatAccessField`: one switch for Live's chat tools.
pub fn live_chat_access_field<S: 'static>(
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, bool) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    field(
        "live-chat-access-row",
        "Let Live use the open chat",
        Some(
            "Live can read the chat on screen, send to it, stop it, open other chats and start new ones. Messages it sends show “By voice”.",
        ),
        live_switch("live-chat-access-switch", "Let Live use the open chat", checked, disabled, on_change, p),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )
}

/// "English, Spanish … and Chinese".
fn live_voice_language_list() -> String {
    let names: Vec<&str> = LIVE_VOICE_LANGUAGES.iter().map(|language| language.name).collect();
    if names.len() > 1 {
        format!("{} and {}", names[..names.len() - 1].join(", "), names[names.len() - 1])
    } else {
        names.first().copied().unwrap_or("").to_owned()
    }
}

/// `LiveVoiceApprovalField`: whether Live answers approvals by voice, and in which languages.
pub fn live_voice_approval_field<S: 'static>(
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, bool) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let description = format!(
        "When the chat on screen asks to run or change something, Live reads it out and you can say allow or deny. Voice allows once only; passwords, payments and similar requests still need a tap.\nWorks in {}.",
        live_voice_language_list()
    );
    field(
        "live-voice-approval-row",
        "Answer approvals by voice",
        Some(&description),
        live_switch("live-voice-approval-switch", "Answer approvals by voice", checked, disabled, on_change, p),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )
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

/// `LiveVoicePhraseList`: what to say, per language, so nobody has to guess the phrases.
pub fn live_voice_phrase_list<S: 'static>(
    fold: DisclosureOpenState,
    access: impl Fn(&mut S) -> &mut DisclosureOpenState + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let rows = LIVE_VOICE_LANGUAGES.iter().map(|language| {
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
    });
    settings_disclosure(
        "live-voice-phrases-toggle",
        "What to say",
        Some(&format!("Allow and deny phrases in {} languages", LIVE_VOICE_LANGUAGES.len())),
        None,
        fold.is_open(false, false),
        col().key("live-voice-phrase-list").w_full().children(rows),
        move |s: &mut S| {
            access(s).toggle(false, false);
        },
        Chrome::Settings,
        p,
        t,
    )
}

/// "Let Live move through Aiden".
const LIVE_APP_CONTROL_LABEL: &str = "Let Live move through Aiden";

/// `LiveAppControlField`: the switch is the user's alone, so it carries `data-live-guard="you"`.
pub fn live_app_control_field<S: 'static>(
    checked: bool,
    disabled: bool,
    on_change: impl Fn(&mut S, bool) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let toggle = live_switch("aiden-live-app-control-switch", LIVE_APP_CONTROL_LABEL, checked, disabled, on_change, p);
    field(
        "aiden-live-app-control-row",
        LIVE_APP_CONTROL_LABEL,
        Some(
            "Live can open pages, press buttons and fill in fields in this window. It asks you before deleting or signing out, and never answers approvals or touches keys.",
        ),
        attach_guard(toggle, LiveGuard::You),
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )
}

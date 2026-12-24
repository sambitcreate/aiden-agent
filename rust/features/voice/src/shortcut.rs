//! Dictation shortcut, switches, and Linux paste settings
//! (`renderer/components/settings/dictation-shortcut-settings.tsx`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::settings::{Chrome, DisclosureOpenState, FieldLayout, field, field_set, settings_disclosure};
use aiden_ui::components::text::{BadgeColor, badge, callout};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use aiden_voice::preferences::{DictationActivationMode, DictationLinuxPasteMethod};
use rune::{El, col, icon, row, text};

/// Host desktop capabilities relevant to dictation shortcuts & Linux paste.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DictationShortcutCapabilities {
    /// Whether the desktop supports hold-to-talk key release detection.
    pub dictation_hold_to_talk: bool,
    /// Whether the desktop portal assigns a hold shortcut per session.
    pub dictation_hold_setup: bool,
    /// Host platform string (`"darwin"`, `"linux"`, `"other"`).
    pub platform: String,
    /// Whether Linux keystroke paste controls are available.
    pub linux_paste: bool,
    /// macOS Accessibility paste (`accessibilityPaste`).
    pub accessibility_paste: bool,
    /// The portal's hold trigger description, shown instead of the binding (`dictationHoldTrigger`).
    pub dictation_hold_trigger: Option<String>,
}

/// `checkAccessibilityPermission` state.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AccessibilityPermission {
    /// Not checked yet.
    #[default]
    Checking,
    /// Aiden may paste.
    Granted,
    /// Paste access is needed.
    Needed,
    /// The check failed with this message.
    Error(String),
}

/// The global `dictation.toggle` shortcut (`useShortcuts` + `shortcut:get`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DictationHotkeyState {
    /// Still reading the saved shortcut.
    #[default]
    Checking,
    /// The saved shortcut could not be read.
    Unreadable,
    /// The binding (pretty accelerator) and its runtime state.
    Ready {
        /// `prettyAccelerator(binding)`, `None` when unbound.
        binding: Option<String>,
        /// `"active"`, `"unavailable"` or off.
        runtime: Option<String>,
    },
}

/// Detected Linux paste tool status reported by main.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinuxPasteToolStatus {
    /// Session type (`"x11"` or `"wayland"`).
    pub session: String,
    /// Desktop environment (`"gnome"`, `"kde"`, `"other"`).
    pub desktop: String,
    /// Installed keystroke tools found on PATH.
    pub installed: Vec<String>,
    /// Selected primary tool, if any.
    pub tool: Option<String>,
    /// Recommended tool to install when none found.
    pub install_hint: Option<String>,
}

impl LinuxPasteToolStatus {
    /// Whether this status carries a recognized Linux display session.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        matches!(self.session.as_str(), "x11" | "wayland")
    }
}

/// Settings mutation emitted by [`dictation_shortcut_view`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DictationShortcutPatch {
    /// Change shortcut activation behavior.
    ActivationMode(DictationActivationMode),
    /// Toggle stop-after-silence.
    SilenceStop(bool),
    /// Toggle transcript cleanup.
    Cleanup(bool),
    /// Toggle sounds.
    Sounds(bool),
    /// Change Linux paste method.
    LinuxPasteMethod(DictationLinuxPasteMethod),
    /// Manage shortcuts (Settings → Keyboard shortcuts).
    ManageShortcuts,
    /// Retry reading the saved shortcut.
    RetryShortcuts,
    /// Grant access (`accessibility.request`).
    GrantAccessibility,
    /// Open System Settings → Accessibility.
    OpenAccessibilitySettings,
    /// Check again.
    CheckAccessibility,
}

/// State for the dictation shortcut & behavior settings section.
#[derive(Clone, Debug)]
pub struct DictationShortcutState {
    /// Host capabilities.
    pub capabilities: DictationShortcutCapabilities,
    /// Current activation mode.
    pub activation_mode: DictationActivationMode,
    /// Stop recording after silence.
    pub silence_stop: bool,
    /// Clean up transcript with AI.
    pub cleanup: bool,
    /// Play dictation sounds.
    pub sounds: bool,
    /// Linux paste method.
    pub linux_paste_method: DictationLinuxPasteMethod,
    /// The Linux paste tool probe (`None` = malformed or no answer).
    pub linux_paste_status: Option<LinuxPasteToolStatus>,
    /// Whether the probe is still running.
    pub linux_paste_status_loading: bool,
    /// Whether a paste method save is in flight.
    pub paste_busy: bool,
    /// The dictation hotkey row.
    pub hotkey: DictationHotkeyState,
    /// The Accessibility access row.
    pub accessibility: AccessibilityPermission,
    /// Whether a Grant access request is in flight.
    pub accessibility_requesting: bool,
    /// Whether a behavior save is currently in flight. A second choice waits for it, except Press
    /// to toggle: it takes the question back that the desktop is asking.
    pub behavior_busy: bool,
    /// Whether behavior dropdown is open.
    pub behavior_open: bool,
    /// Whether paste method dropdown is open.
    pub paste_open: bool,
    /// Error toast/banner message from a failed save.
    pub error: Option<String>,
    /// Disclosure fold for "Capture options" (`#1136`).
    pub capture_fold: DisclosureOpenState,
}

impl Default for DictationShortcutState {
    fn default() -> Self {
        Self {
            capabilities: DictationShortcutCapabilities::default(),
            activation_mode: DictationActivationMode::Toggle,
            silence_stop: false,
            cleanup: false,
            sounds: false,
            linux_paste_method: DictationLinuxPasteMethod::Auto,
            linux_paste_status: None,
            linux_paste_status_loading: false,
            paste_busy: false,
            hotkey: DictationHotkeyState::Checking,
            accessibility: AccessibilityPermission::Checking,
            accessibility_requesting: false,
            behavior_busy: false,
            behavior_open: false,
            paste_open: false,
            error: None,
            capture_fold: DisclosureOpenState::default(),
        }
    }
}

/// The failed behavior change (`toast.error`).
pub const BEHAVIOR_SAVE_FAILED: &str = "Aiden couldn’t change dictation settings. Your desktop may not support hold shortcuts or the request was cancelled.";
/// The failed switch save.
pub const SWITCH_SAVE_FAILED: &str = "Couldn’t change dictation settings.";
/// The failed paste method save.
pub const PASTE_METHOD_SAVE_FAILED: &str = "Couldn’t change the paste method.";

impl DictationShortcutState {
    /// Record a failed behavior change.
    pub fn fail_behavior_save(&mut self) {
        self.behavior_busy = false;
        self.error = Some(BEHAVIOR_SAVE_FAILED.to_owned());
    }

    /// Record a failed switch save.
    pub fn fail_switch_save(&mut self) {
        self.error = Some(SWITCH_SAVE_FAILED.to_owned());
    }

    /// Record a failed paste method save.
    pub fn fail_paste_method_save(&mut self) {
        self.paste_busy = false;
        self.error = Some(PASTE_METHOD_SAVE_FAILED.to_owned());
    }
}

fn mode_label(mode: DictationActivationMode) -> &'static str {
    match mode {
        DictationActivationMode::Toggle => "Press to toggle",
        DictationActivationMode::Hold => "Hold to dictate",
        DictationActivationMode::Hybrid => "Tap or hold",
    }
}

fn mode_description(mode: DictationActivationMode) -> &'static str {
    match mode {
        DictationActivationMode::Hold => "Hold the shortcut while speaking; release it to transcribe.",
        DictationActivationMode::Hybrid => {
            "Tap to start and tap again to stop, or hold while speaking and release to transcribe."
        }
        DictationActivationMode::Toggle => "Press once to start; press again to stop and transcribe.",
    }
}

fn paste_method_label(method: DictationLinuxPasteMethod) -> &'static str {
    match method {
        DictationLinuxPasteMethod::Auto => "Ctrl+V",
        DictationLinuxPasteMethod::CtrlShiftV => "Ctrl+Shift+V",
        DictationLinuxPasteMethod::ShiftInsert => "Shift+Insert",
        DictationLinuxPasteMethod::SuperV => "Super+V",
        DictationLinuxPasteMethod::Type => "Type the text",
        DictationLinuxPasteMethod::Copy => "Copy only",
    }
}

fn paste_method_description(method: DictationLinuxPasteMethod) -> &'static str {
    match method {
        DictationLinuxPasteMethod::Auto => {
            "Puts the transcript on the clipboard, presses Ctrl+V, then puts your previous clipboard text back."
        }
        DictationLinuxPasteMethod::CtrlShiftV => "Like Ctrl+V, for terminals that paste with Ctrl+Shift+V.",
        DictationLinuxPasteMethod::ShiftInsert => {
            "Presses Shift+Insert, which many terminals read from the primary selection."
        }
        DictationLinuxPasteMethod::SuperV => {
            "Puts the transcript on the clipboard, presses Super+V (Omarchy universal paste), then puts your previous clipboard text back."
        }
        DictationLinuxPasteMethod::Type => {
            "Types the transcript key by key and leaves the clipboard alone. Slower, and some characters may not type."
        }
        DictationLinuxPasteMethod::Copy => "Only copies the transcript. Paste it yourself with Ctrl+V.",
    }
}

/// `toolDescription`.
fn tool_description(status: Option<&LinuxPasteToolStatus>, loading: bool) -> String {
    if loading {
        return "Looking for a keystroke tool on PATH.".to_owned();
    }
    let Some(status) = status.filter(|s| s.is_valid()) else {
        return "Aiden couldn’t check for keystroke tools. Transcripts are copied when pasting fails.".to_owned();
    };
    let session = format!(
        "{} session",
        match status.session.as_str() {
            "x11" => "X11",
            "wayland" => "Wayland",
            _ => "unknown",
        }
    );
    if status.tool.is_some() {
        return format!(
            "Found {} for this {session}. If a tool fails, Aiden tries the next, then copies the transcript.",
            status.installed.join(", ")
        );
    }
    let uinput_only = if status.session == "wayland" && status.desktop != "other" {
        " GNOME and KDE on Wayland need dotool or ydotool (with ydotoold running)."
    } else {
        ""
    };
    format!(
        "Install {} to paste automatically on this {session}; until then transcripts are copied.{uinput_only}",
        status.install_hint.as_deref().unwrap_or("ydotool")
    )
}

fn small_button<S: 'static>(
    key: &str,
    label: &str,
    variant: Variant,
    disabled: bool,
    on: impl Fn(&mut S) + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    Button::new(key, label)
        .variant(variant)
        .size(Size::Small)
        .disabled(disabled)
        .on_press(move |s: &mut S, _tx| on(s))
        .build(p, t)
}

/// `DictationHotkey`.
fn hotkey_row<S: 'static>(
    state: &DictationShortcutState,
    on_patch: impl Fn(&mut S, DictationShortcutPatch) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let manage = {
        let cb = on_patch.clone();
        small_button(
            "dictation-manage-shortcuts",
            "Manage shortcuts",
            Variant::Filled,
            false,
            move |s| {
                cb(s, DictationShortcutPatch::ManageShortcuts);
            },
            p,
            t,
        )
    };
    let (description, control) = match &state.hotkey {
        DictationHotkeyState::Unreadable => {
            let cb = on_patch;
            (
                "The saved shortcut could not be read.".to_owned(),
                row()
                    .gap(8.0)
                    .items_center()
                    .child(badge("Unavailable", BadgeColor::Red, false, p, t))
                    .child(small_button(
                        "dictation-shortcut-retry",
                        "Retry",
                        Variant::Filled,
                        false,
                        move |s| {
                            cb(s, DictationShortcutPatch::RetryShortcuts);
                        },
                        p,
                        t,
                    ))
                    .child(manage),
            )
        }
        DictationHotkeyState::Checking => {
            ("Checking the saved global shortcut.".to_owned(), badge("Checking…", BadgeColor::Gray, false, p, t))
        }
        DictationHotkeyState::Ready { binding, runtime } => {
            let (label, color) = match runtime.as_deref() {
                Some("active") => ("Active", BadgeColor::Green),
                Some("unavailable") => ("Unavailable", BadgeColor::Red),
                _ => ("Off", BadgeColor::Gray),
            };
            let shown =
                state.capabilities.dictation_hold_trigger.clone().or_else(|| binding.clone()).unwrap_or_default();
            (
                if state.capabilities.accessibility_paste {
                    "Press it from anywhere to dictate into the focused text field. When nothing editable is focused, the transcript is copied to the clipboard."
                } else {
                    "Press it from anywhere to dictate. The completed transcript is copied to the clipboard."
                }
                .to_owned(),
                row()
                    .gap(8.0)
                    .items_center()
                    .child(badge(label, color, false, p, t))
                    .child(text(shown).font(t.small_strong).color(p.text))
                    .child(manage),
            )
        }
    };
    field(
        "dictation-hotkey-field",
        "Dictation hotkey",
        Some(&description),
        control,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )
}

/// `AccessibilityAccess`.
fn accessibility_row<S: 'static>(
    state: &DictationShortcutState,
    on_patch: impl Fn(&mut S, DictationShortcutPatch) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let check = |key: &str, disabled: bool| {
        let cb = on_patch.clone();
        small_button(
            key,
            "Check again",
            Variant::Transparent,
            disabled,
            move |s| cb(s, DictationShortcutPatch::CheckAccessibility),
            p,
            t,
        )
    };
    match &state.accessibility {
        AccessibilityPermission::Checking => field(
            "accessibility-field",
            "Accessibility access",
            Some("Checking whether Aiden can paste dictated text into other apps."),
            badge("Checking…", BadgeColor::Gray, false, p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        AccessibilityPermission::Granted => field(
            "accessibility-field",
            "Accessibility access",
            Some(
                "Lets Aiden paste dictated text into the focused text field. This access is local and is not shared with the transcription provider.",
            ),
            row()
                .gap(8.0)
                .items_center()
                .child(badge("Granted", BadgeColor::Green, false, p, t))
                .child(check("accessibility-check", false)),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ),
        status => {
            let requesting = state.accessibility_requesting;
            let (title, body, tone) = match status {
                AccessibilityPermission::Error(message) => ("Accessibility check failed", message.clone(), Tone::Red),
                _ => (
                    "Paste access needed",
                    "Allow the current Aiden app to paste automatically. Until then, completed transcripts are copied."
                        .to_owned(),
                    Tone::Accent,
                ),
            };
            let (grant, open) = (on_patch.clone(), on_patch.clone());
            let buttons = row()
                .gap(8.0)
                .mt(12.0)
                .child(small_button(
                    "accessibility-grant",
                    if requesting { "Checking…" } else { "Grant access" },
                    Variant::Filled,
                    requesting,
                    move |s| {
                        grant(s, DictationShortcutPatch::GrantAccessibility);
                    },
                    p,
                    t,
                ))
                .child(small_button(
                    "accessibility-open-settings",
                    "Open System Settings",
                    Variant::Filled,
                    requesting,
                    move |s| {
                        open(s, DictationShortcutPatch::OpenAccessibilitySettings);
                    },
                    p,
                    t,
                ))
                .child(check("accessibility-check", requesting));
            let mut c = col().child(callout(title, Some(body), Some(tone), p, t)).child(buttons).busy(requesting);
            if matches!(status, AccessibilityPermission::Error(_)) {
                c = c.role("alert");
            }
            field(
                "accessibility-field",
                "Accessibility access",
                Some(
                    "Optional and used only for local paste. Dictation still works without it and keeps the transcript on your clipboard.",
                ),
                c,
                FieldLayout::Vertical,
                Chrome::Settings,
                p,
                t,
            )
        }
    }
}

/// `DictationLinuxPasteSettings`.
fn linux_paste_rows<S: 'static>(
    state: &DictationShortcutState,
    access: impl Fn(&mut S) -> &mut DictationShortcutState + Copy + 'static,
    on_patch: impl Fn(&mut S, DictationShortcutPatch) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> Vec<El> {
    let method = state.linux_paste_method;
    let mut ctrl = col().gap(4.0).child(
        select_trigger(
            "linux-paste-trigger",
            "Dictation paste method",
            paste_method_label(method),
            state.paste_open,
            (SelectSize::Small, false),
            move |s: &mut S| {
                let st = access(s);
                st.paste_open = !st.paste_open;
                st.behavior_open = false;
            },
            p,
            t,
        )
        .busy(state.paste_busy),
    );
    if state.paste_open {
        let mut menu = crate::with_shadows(
            col()
                .key("linux-paste-menu")
                .role("listbox")
                .label("Dictation paste method")
                .gap(2.0)
                .padding(4.0)
                .min_w(180.0)
                .radius(aiden_theme::generated::RADII.popover)
                .fill(p.popover)
                .border(1.0, p.border_field)
                .anchored("linux-paste-trigger".to_owned(), rune::Side::Bottom, rune::Align::End, 4.0)
                .raise(),
            p.elevation.popover,
        );
        for opt in [
            DictationLinuxPasteMethod::Auto,
            DictationLinuxPasteMethod::CtrlShiftV,
            DictationLinuxPasteMethod::ShiftInsert,
            DictationLinuxPasteMethod::SuperV,
            DictationLinuxPasteMethod::Type,
            DictationLinuxPasteMethod::Copy,
        ] {
            let cb = on_patch.clone();
            let selected = opt == method;
            let mut item = row()
                .key(format!("paste-opt-{}", opt.as_str()))
                .role("option")
                .label(paste_method_label(opt))
                .checked(selected)
                .focusable(true)
                .items_center()
                .justify_between()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(aiden_theme::generated::RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut S| {
                    let st = access(s);
                    st.paste_open = false;
                    if st.paste_busy || st.linux_paste_method == opt {
                        return;
                    }
                    st.paste_busy = true;
                    st.error = None;
                    cb(s, DictationShortcutPatch::LinuxPasteMethod(opt));
                })
                .child(text(paste_method_label(opt)).font(t.small).color(p.text));
            if selected {
                item = item.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
            }
            menu = menu.child(item);
        }
        ctrl = ctrl.child(menu);
    }
    let mut rows = vec![field(
        "linux-paste-method-field",
        "Paste method",
        Some(paste_method_description(method)),
        ctrl,
        FieldLayout::Trailing,
        Chrome::Settings,
        p,
        t,
    )];
    if method != DictationLinuxPasteMethod::Copy {
        let status = state.linux_paste_status.as_ref().filter(|s| s.is_valid());
        let tool = if state.linux_paste_status_loading {
            "Checking…".to_owned()
        } else {
            status.and_then(|s| s.tool.clone()).unwrap_or_else(|| "None found".to_owned())
        };
        rows.push(field(
            "linux-paste-tool-field",
            "Paste tool",
            Some(&tool_description(status, state.linux_paste_status_loading)),
            text(tool).font(t.small_strong).color(p.text),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }
    rows
}

/// Render the Dictation shortcut section (`DictationShortcutSettings`).
#[allow(clippy::too_many_lines)]
pub fn dictation_shortcut_view<S: 'static>(
    state: &DictationShortcutState,
    access: impl Fn(&mut S) -> &mut DictationShortcutState + Copy + 'static,
    on_patch: impl Fn(&mut S, DictationShortcutPatch) + Clone + 'static,
    p: &Pal,
    t: &Type,
) -> El {
    let caps = &state.capabilities;
    let mut rows = Vec::new();
    if let Some(err) = &state.error {
        rows.push(col().px(16.0).py(8.0).child(
            text(err.clone()).key("shortcut-error").role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap(),
        ));
    }
    rows.push(hotkey_row(state, on_patch.clone(), p, t));
    if caps.accessibility_paste {
        rows.push(accessibility_row(state, on_patch.clone(), p, t));
    } else if caps.linux_paste {
        rows.extend(linux_paste_rows(state, access, on_patch.clone(), p, t));
    } else {
        rows.push(col().key("dictation-copy-only").px(16.0).py(12.0).child(callout(
            "Completed transcripts are copied to the clipboard so you can paste them into any app.",
            None,
            Some(Tone::Accent),
            p,
            t,
        )));
    }

    let can_choose_hold = caps.dictation_hold_to_talk || caps.dictation_hold_setup;
    let setup_only = caps.dictation_hold_setup && !caps.dictation_hold_to_talk;
    if can_choose_hold {
        let mode = state.activation_mode;
        let mut description = mode_description(mode).to_owned();
        if setup_only {
            description
                .push_str(" Choose Hold to dictate to let your desktop assign a hold shortcut for this session.");
        }
        let mut ctrl = col().gap(4.0).child(
            select_trigger(
                "shortcut-behavior-trigger",
                "Dictation shortcut behavior",
                mode_label(mode),
                state.behavior_open,
                (SelectSize::Small, false),
                move |s: &mut S| {
                    let st = access(s);
                    st.behavior_open = !st.behavior_open;
                    st.paste_open = false;
                },
                p,
                t,
            )
            .busy(state.behavior_busy),
        );
        if state.behavior_open {
            let mut menu = crate::with_shadows(
                col()
                    .key("shortcut-behavior-menu")
                    .role("listbox")
                    .label("Dictation shortcut behavior")
                    .gap(2.0)
                    .padding(4.0)
                    .min_w(180.0)
                    .radius(aiden_theme::generated::RADII.popover)
                    .fill(p.popover)
                    .border(1.0, p.border_field)
                    .anchored("shortcut-behavior-trigger".to_owned(), rune::Side::Bottom, rune::Align::End, 4.0)
                    .raise(),
                p.elevation.popover,
            );
            for opt in [DictationActivationMode::Hold, DictationActivationMode::Hybrid, DictationActivationMode::Toggle]
            {
                let cb = on_patch.clone();
                let selected = opt == mode;
                let mut item = row()
                    .key(format!("mode-opt-{}", opt.as_str()))
                    .role("option")
                    .label(mode_label(opt))
                    .checked(selected)
                    .focusable(true)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .px(8.0)
                    .py(6.0)
                    .radius(aiden_theme::generated::RADII.control)
                    .hover_fill(p.list_hover)
                    .on_press(move |s: &mut S, tx: &mut rune::Tx| {
                        let st = access(s);
                        st.behavior_open = false;
                        // Not disabled while it saves: the trigger keeps focus, and a
                        // second choice waits for the first to land. Press to toggle does not:
                        // on Linux the desktop's permission dialog may stay open for minutes.
                        tx.focus("shortcut-behavior-trigger", false);
                        let takes_back = st.behavior_busy && opt == DictationActivationMode::Toggle;
                        if !takes_back && (st.behavior_busy || st.activation_mode == opt) {
                            return;
                        }
                        st.behavior_busy = true;
                        st.error = None;
                        cb(s, DictationShortcutPatch::ActivationMode(opt));
                    })
                    .child(text(mode_label(opt)).font(t.small).color(p.text));
                if selected {
                    item = item.child(icon(&lucide::CHECK, 14.0).color(p.accent).a11y_hidden());
                }
                menu = menu.child(item);
            }
            ctrl = ctrl.child(menu);
        }
        rows.push(field(
            "shortcut-behavior-field",
            "Shortcut behavior",
            Some(&description),
            ctrl,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    } else {
        rows.push(field(
            "shortcut-behavior-plain",
            "Shortcut behavior",
            Some("Press the global dictation shortcut once to start and again to stop."),
            text(mode_label(DictationActivationMode::Toggle)).font(t.small).color(p.text2),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    let switch_row = |key: &str,
                      label: &'static str,
                      description: &str,
                      checked: bool,
                      patch: fn(bool) -> DictationShortcutPatch| {
        let cb = on_patch.clone();
        field(
            key,
            label,
            Some(description),
            switch(
                &format!("switch-{key}"),
                label,
                checked,
                move |s: &mut S| {
                    access(s).error = None;
                    cb(s, patch(!checked));
                },
                p,
            ),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        )
    };
    // Clean up transcript stays visible in Dictation shortcut (sends text to model, #1136).
    rows.push(switch_row(
        "cleanup",
        "Clean up transcript",
        "Optionally polish punctuation and filler words with your current chat model before pasting. That sends the transcript to the model. The original words stay if cleanup fails.",
        state.cleanup,
        DictationShortcutPatch::Cleanup,
    ));

    let capture_rows = vec![
        switch_row(
            "silence-stop",
            "Stop after silence",
            if caps.dictation_hold_to_talk {
                "Applies to every shortcut behavior. Release or press the shortcut again to stop manually."
            } else {
                "Press the shortcut again to stop manually."
            },
            state.silence_stop,
            DictationShortcutPatch::SilenceStop,
        ),
        switch_row(
            "sounds",
            "Play sounds",
            "Short start, stop, and done cues from the dictation pill. Off by default.",
            state.sounds,
            DictationShortcutPatch::Sounds,
        ),
    ];
    let capture_summary = format!(
        "Silence stop {} · Sounds {}",
        if state.silence_stop { "on" } else { "off" },
        if state.sounds { "on" } else { "off" },
    );
    let capture_open = state.capture_fold.is_open(false, false);

    col()
        .key("dictation-shortcut-root")
        .w_full()
        .child(field_set("dictation-shortcut-settings", "Dictation shortcut", None, rows, Chrome::Settings, p, t))
        .child(settings_disclosure(
            "dictation-capture-options-fold",
            "Capture options",
            Some(&capture_summary),
            None,
            capture_open,
            col().w_full().children(capture_rows),
            move |s: &mut S| {
                access(s).capture_fold.toggle(false, false);
            },
            Chrome::Settings,
            p,
            t,
        ))
}

//! port-of: renderer/components/settings/dictation-shortcut-settings.test.tsx

use aiden_feature_voice::shortcut::{
    DictationShortcutBanners, DictationShortcutCapabilities, DictationShortcutPatch, DictationShortcutState,
    LinuxPasteToolStatus, dictation_shortcut_view, save_failure,
};
use aiden_rune_test::Harness;
use aiden_voice::preferences::{DictationActivationMode, DictationLinuxPasteMethod};
use rune::{Cx, El};

use crate::{busy, has_text, test_look, text_content};

/// The section over a settings store (`settings:set`): patches land unless the save is gated or fails.
#[derive(Default)]
struct Host {
    state: DictationShortcutState,
    saves: Vec<DictationShortcutPatch>,
    /// `saveGate`: saves wait here until [`finish_save`].
    gated: bool,
    pending: Vec<DictationShortcutPatch>,
    save_fails: bool,
    failure: Option<&'static str>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    let banners = DictationShortcutBanners { section: crate::save_banner(s.failure), linux_paste: None };
    dictation_shortcut_view(&s.state, |h: &mut Host| &mut h.state, on_patch, banners, &crate::motion(), &p, &t)
}

fn on_patch(h: &mut Host, patch: DictationShortcutPatch) {
    h.saves.push(patch.clone());
    if h.gated {
        h.pending.push(patch);
        return;
    }
    land(h, patch);
}

/// What the host does once `settings:set` answers.
fn land(h: &mut Host, patch: DictationShortcutPatch) {
    let st = &mut h.state;
    if h.save_fails {
        // `useSettingsSave` rolls the optimistic value back and keeps the failure for its banner.
        st.activation_mode = DictationActivationMode::Toggle;
        (st.behavior_busy, st.paste_busy) = (false, false);
        h.failure = save_failure(&patch);
        return;
    }
    match patch {
        DictationShortcutPatch::ActivationMode(mode) => {
            st.activation_mode = mode;
            st.behavior_busy = false;
        }
        DictationShortcutPatch::SilenceStop(on) => st.silence_stop = on,
        DictationShortcutPatch::Cleanup(on) => st.cleanup = on,
        DictationShortcutPatch::Sounds(on) => st.sounds = on,
        DictationShortcutPatch::LinuxPasteMethod(method) => {
            st.linux_paste_method = method;
            st.paste_busy = false;
        }
        _ => {}
    }
}

fn finish_save(h: &mut Harness<Host>) {
    h.update(|s, _| {
        s.gated = false;
        for patch in std::mem::take(&mut s.pending) {
            land(s, patch);
        }
    });
    h.settle();
}

fn caps(f: impl FnOnce(&mut DictationShortcutCapabilities)) -> DictationShortcutCapabilities {
    let mut c = DictationShortcutCapabilities { platform: "other".into(), ..Default::default() };
    f(&mut c);
    c
}

/// `mount`: `linux_paste_status` is what `dictation:linuxPasteStatus` would answer.
fn mount(
    capabilities: DictationShortcutCapabilities,
    configure: impl FnOnce(&mut DictationShortcutState),
    linux_paste_status: Option<LinuxPasteToolStatus>,
) -> Harness<Host> {
    let mut state = DictationShortcutState { capabilities, linux_paste_status, ..Default::default() };
    configure(&mut state);
    let mut h = Harness::mount(Host { state, ..Host::default() }, view, (900.0, 1400.0), false);
    h.settle();
    assert!(has_text(&h, "Clean up transcript"));
    h
}

fn behavior_label(h: &Harness<Host>) -> Option<String> {
    text_content(h, "shortcut-behavior-trigger")
}

fn present(h: &Harness<Host>, key: &str) -> bool {
    h.by_key(key).is_some()
}

/// Open a combobox and click the option named `name`.
fn choose(h: &mut Harness<Host>, trigger: &str, name: &str) {
    h.focus(trigger);
    assert!(h.click(trigger), "combobox {trigger}");
    h.settle();
    let option = h.by_role("option", name).unwrap_or_else(|| panic!("option {name:?}"));
    h.click_node(&option);
    h.settle();
    assert!(h.all_by_role("option").is_empty(), "the menu closes");
}

fn shows_mode(h: &Harness<Host>, label: &str) -> bool {
    behavior_label(h).is_some_and(|l| l.contains(label)) || has_text(h, label)
}

const HYBRID: &str = "Tap to start and tap again to stop, or hold while speaking and release to transcribe.";

/// ts: a desktop with one behavior states it as a plain row with nothing to choose
#[test]
fn a_desktop_with_one_behavior_states_it_as_a_plain_row_with_nothing_to_choose() {
    let h = mount(caps(|_| {}), |_| {}, None);
    assert!(has_text(&h, "Press the global dictation shortcut once to start and again to stop."));
    assert!(!present(&h, "shortcut-behavior-trigger"));
    assert!(h.all_by_role("radio").is_empty());
}

/// ts: the row describes the saved behavior next to its selector
#[test]
fn the_row_describes_the_saved_behavior_next_to_its_selector() {
    let h =
        mount(caps(|c| c.dictation_hold_to_talk = true), |s| s.activation_mode = DictationActivationMode::Hybrid, None);
    assert!(behavior_label(&h).is_some_and(|l| l.contains("Tap or hold")));
    assert!(has_text(&h, HYBRID));
    assert!(!has_text(&h, "Press once to start; press again to stop and transcribe."));
}

/// ts: choosing a behavior saves it and the description follows
#[test]
fn choosing_a_behavior_saves_it_and_the_description_follows() {
    let mut h = mount(caps(|c| c.dictation_hold_to_talk = true), |_| {}, None);
    choose(&mut h, "shortcut-behavior-trigger", "Tap or hold");
    assert_eq!(h.state().saves.first(), Some(&DictationShortcutPatch::ActivationMode(DictationActivationMode::Hybrid)));
    assert!(has_text(&h, HYBRID));
}

/// rust-only: while a behavior saves, focus stays on the selector and a second choice queues after it
#[test]
fn while_a_behavior_saves_focus_stays_on_the_selector_and_a_second_choice_queues_after_it() {
    let mut h = mount(caps(|c| c.dictation_hold_to_talk = true), |_| {}, None);
    h.update(|s, _| s.gated = true);

    choose(&mut h, "shortcut-behavior-trigger", "Tap or hold");
    assert!(busy(&h, "shortcut-behavior-trigger"));
    assert!(h.focused().is_some_and(|k| k.ends_with("shortcut-behavior-trigger")), "focus: {:?}", h.focused());

    choose(&mut h, "shortcut-behavior-trigger", "Hold to dictate");
    finish_save(&mut h);
    assert!(!busy(&h, "shortcut-behavior-trigger"));
    assert_eq!(
        h.state().saves,
        [
            DictationShortcutPatch::ActivationMode(DictationActivationMode::Hybrid),
            DictationShortcutPatch::ActivationMode(DictationActivationMode::Hold)
        ]
    );
    assert!(shows_mode(&h, "Hold to dictate"));
    assert_eq!(h.state().state.activation_mode, DictationActivationMode::Hold);
    assert!(h.focused().is_some_and(|k| k.ends_with("shortcut-behavior-trigger")), "focus: {:?}", h.focused());
}

/// rust-only: on Linux a hold behavior waits for the desktop's permission dialog. Press to toggle
/// takes that request back instead of waiting for it.
#[test]
fn press_to_toggle_takes_back_a_behavior_the_desktop_is_still_asking_about() {
    let mut h = mount(caps(|c| c.dictation_hold_setup = true), |_| {}, None);
    h.update(|s, _| s.gated = true);
    choose(&mut h, "shortcut-behavior-trigger", "Hold to dictate");
    choose(&mut h, "shortcut-behavior-trigger", "Press to toggle");
    let chosen = [DictationActivationMode::Hold, DictationActivationMode::Toggle];
    assert_eq!(h.state().saves, chosen.map(DictationShortcutPatch::ActivationMode));
}

/// ts: a desktop that assigns the hold shortcut keeps saying so while Press to toggle is selected
#[test]
fn a_desktop_that_assigns_the_hold_shortcut_keeps_saying_so_while_press_to_toggle_is_selected() {
    let h = mount(caps(|c| c.dictation_hold_setup = true), |_| {}, None);
    assert!(behavior_label(&h).is_some_and(|l| l.contains("Press to toggle")));
    assert!(has_text(&h, "let your desktop assign a hold shortcut for this session"));
}

/// ts: each dictation switch is named by its row and saves its own setting
#[test]
fn each_dictation_switch_is_named_by_its_row_and_saves_its_own_setting() {
    let mut h = mount(caps(|_| {}), |_| {}, None);
    // Clean up transcript stays outside the Capture options fold (#1136); open Capture options for the other two.
    assert!(h.by_role("switch", "Clean up transcript").is_some());
    assert!(h.click("dictation-capture-options-fold"));
    h.settle();
    for name in ["Stop after silence", "Clean up transcript", "Play sounds"] {
        let node = h.by_role("switch", name).unwrap_or_else(|| panic!("switch {name:?}"));
        h.click_node(&node);
        h.settle();
    }
    assert_eq!(
        h.state().saves,
        vec![
            DictationShortcutPatch::SilenceStop(true),
            DictationShortcutPatch::Cleanup(true),
            DictationShortcutPatch::Sounds(true),
        ]
    );
}

/// ts: a failed switch save says so without blaming hold shortcuts
#[test]
fn a_failed_switch_save_says_so_without_blaming_hold_shortcuts() {
    let mut h = mount(caps(|_| {}), |_| {}, None);
    assert!(h.click("dictation-capture-options-fold"));
    h.settle();
    h.update(|s, _| s.save_fails = true);
    let node = h.by_role("switch", "Play sounds").expect("Play sounds switch");
    h.click_node(&node);
    h.settle();
    assert!(has_text(&h, "Couldn’t change dictation sounds."));
    assert!(!has_text(&h, "hold shortcuts"));
    assert!(!h.state().state.sounds);
}

/// ts: a failed behavior change explains that hold shortcuts may be unsupported
#[test]
fn a_failed_behavior_change_explains_that_hold_shortcuts_may_be_unsupported() {
    let mut h = mount(caps(|c| c.dictation_hold_to_talk = true), |_| {}, None);
    h.update(|s, _| s.save_fails = true);
    choose(&mut h, "shortcut-behavior-trigger", "Tap or hold");
    assert!(has_text(&h, "Your desktop may not support hold shortcuts"));
    assert!(!busy(&h, "shortcut-behavior-trigger"));
}

fn linux_caps() -> DictationShortcutCapabilities {
    caps(|c| {
        c.platform = "linux".into();
        c.linux_paste = true;
    })
}

fn tool_status(
    session: &str,
    desktop: &str,
    installed: &[&str],
    tool: Option<&str>,
    hint: Option<&str>,
) -> LinuxPasteToolStatus {
    LinuxPasteToolStatus {
        session: session.into(),
        desktop: desktop.into(),
        installed: installed.iter().map(|s| (*s).to_owned()).collect(),
        tool: tool.map(str::to_owned),
        install_hint: hint.map(str::to_owned),
    }
}

/// ts: Linux shows the paste method and the tool main found instead of the copy-only note
#[test]
fn linux_shows_the_paste_method_and_the_tool_main_found_instead_of_the_copy_only_note() {
    let h =
        mount(linux_caps(), |_| {}, Some(tool_status("x11", "other", &["xdotool", "ydotool"], Some("xdotool"), None)));
    let method = h.by_key("linux-paste-trigger").expect("Dictation paste method");
    assert!(method.info.label.as_deref().is_some_and(|l| l.contains("Dictation paste method")));
    assert!(has_text(&h, "Ctrl+V"));
    assert!(has_text(&h, "xdotool"));
    assert!(has_text(
        &h,
        "Found xdotool, ydotool for this X11 session. If a tool fails, Aiden tries the next, then copies the transcript."
    ));
    assert!(!has_text(&h, "Completed transcripts are copied to the clipboard so you can paste them into any app."));
}

/// ts: with no tool for a GNOME Wayland session Settings names one to install
#[test]
fn with_no_tool_for_a_gnome_wayland_session_settings_names_one_to_install() {
    let h = mount(linux_caps(), |_| {}, Some(tool_status("wayland", "gnome", &["wtype"], None, Some("dotool"))));
    assert!(has_text(&h, "None found"));
    assert!(has_text(
        &h,
        "Install dotool to paste automatically on this Wayland session; until then transcripts are copied. GNOME and KDE on Wayland need dotool or ydotool (with ydotoold running)."
    ));
}

/// ts: choosing Copy only saves it and hides the tool row
#[test]
fn choosing_copy_only_saves_it_and_hides_the_tool_row() {
    let mut h = mount(linux_caps(), |_| {}, Some(tool_status("x11", "other", &["xdotool"], Some("xdotool"), None)));
    assert!(has_text(&h, "xdotool"));
    choose(&mut h, "linux-paste-trigger", "Copy only");
    assert_eq!(
        h.state().saves.first(),
        Some(&DictationShortcutPatch::LinuxPasteMethod(DictationLinuxPasteMethod::Copy))
    );
    assert!(has_text(&h, "Only copies the transcript. Paste it yourself with Ctrl+V."));
    assert!(!has_text(&h, "Paste tool"));
}

/// ts: a host without Linux paste shows no method and never asks for the tool status
#[test]
fn a_host_without_linux_paste_shows_no_method_and_never_asks_for_the_tool_status() {
    let h = mount(caps(|_| {}), |_| {}, Some(tool_status("x11", "other", &["xdotool"], Some("xdotool"), None)));
    // Even with a status on hand, a host without Linux paste shows neither the method nor the tool;
    // the desktop host never probes (`linux_paste` is false there).
    assert!(h.by_key("linux-paste-trigger").is_none());
    assert!(!has_text(&h, "Paste tool"));
    assert!(!has_text(&h, "xdotool"));
    assert!(has_text(&h, "Completed transcripts are copied to the clipboard so you can paste them into any app."));
}

/// ts: a malformed tool status reads as unchecked rather than claiming a tool
#[test]
fn a_malformed_tool_status_reads_as_unchecked_rather_than_claiming_a_tool() {
    let h = mount(linux_caps(), |_| {}, Some(tool_status("mir", "", &[], Some("xdotool"), None)));
    assert!(has_text(&h, "Aiden couldn’t check for keystroke tools. Transcripts are copied when pasting fails."));
    assert!(has_text(&h, "None found"));
}

/// rust-only: choosing Super+V saves super-v and describes Omarchy universal paste
#[test]
fn choosing_super_v_saves_super_v_and_describes_omarchy_universal_paste() {
    let mut h = mount(linux_caps(), |_| {}, Some(tool_status("wayland", "wlroots", &["wtype"], Some("wtype"), None)));
    choose(&mut h, "linux-paste-trigger", "Super+V");
    assert_eq!(
        h.state().saves.first(),
        Some(&DictationShortcutPatch::LinuxPasteMethod(DictationLinuxPasteMethod::SuperV))
    );
    assert_eq!(DictationLinuxPasteMethod::SuperV.as_str(), "super-v");
    assert!(has_text(
        &h,
        "Puts the transcript on the clipboard, presses Super+V (Omarchy universal paste), then puts your previous clipboard text back."
    ));
}

/// rust-only: Capture options folds Stop after silence and Play sounds behind a live summary while cleanup stays visible
#[test]
fn capture_options_folds_silence_and_sounds_behind_a_live_summary_while_cleanup_stays_visible() {
    let mut h = mount(caps(|_| {}), |s| s.cleanup = true, None);
    assert!(has_text(&h, "Silence stop off · Sounds off"));
    assert!(!crate::fold_open(&h, "dictation-capture-options-fold"));
    let cleanup = h.by_role("switch", "Clean up transcript").expect("Clean up transcript");
    assert!(!cleanup.info.path.contains("dictation-capture-options-fold"));
    assert!(has_text(&h, "Sends the transcript to your chat model first"));

    assert!(h.click("dictation-capture-options-fold"));
    h.settle();
    assert!(crate::fold_open(&h, "dictation-capture-options-fold"));
    for (name, summary) in
        [("Stop after silence", "Silence stop on · Sounds off"), ("Play sounds", "Silence stop on · Sounds on")]
    {
        let node = h.by_role("switch", name).expect(name);
        h.click_node(&node);
        h.settle();
        assert!(has_text(&h, summary), "{summary}");
    }
}

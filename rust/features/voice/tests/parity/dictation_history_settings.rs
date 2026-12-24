//! port-of: renderer/components/settings/dictation-history-settings.test.tsx

use aiden_feature_voice::history::{
    DictationHistoryAction, DictationHistoryState, HistorySetting, ModelDisplayEntry, dictation_history_controls,
    dictation_history_list, dictation_history_summary,
};
use aiden_feature_voice::{VoiceSpeechPageAction, dialogs::dictation_history_dialogs};
use aiden_rune_test::Harness;
use aiden_voice::history::{
    DictationHistoryAudioMeta, DictationHistoryAudioPolicy, DictationHistoryItem, DictationHistoryOutcome,
    DictationHistoryProvider, DictationHistoryRetention, DictationHistoryStatus,
};
use rune::{Cx, El, col};

use crate::{has_text, is_disabled, test_look, text_content};

#[derive(Default)]
struct Host {
    state: DictationHistoryState,
    actions: Vec<DictationHistoryAction>,
    changes: Vec<String>,
}

fn list_view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    dictation_history_list(&s.state, |h: &mut Host, action| h.actions.push(action), &p, &t)
}

fn controls_view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    col().child(dictation_history_controls(
        &s.state,
        |h: &mut Host| &mut h.state,
        |h: &mut Host, setting| {
            h.changes.push(match setting {
                HistorySetting::Retention(r) => format!("retention:{r:?}"),
                HistorySetting::Audio(a) => format!("audio:{a:?}"),
            });
        },
        |h: &mut Host| h.changes.push("open".to_string()),
        &crate::motion(),
        &p,
        &t,
    ))
}

fn completed_item() -> DictationHistoryItem {
    DictationHistoryItem {
        id: "c1".into(),
        created_at: 1_764_581_400_000,
        status: DictationHistoryStatus::Completed,
        text: "Ship the Aiden build today.".into(),
        raw_text: None,
        error: None,
        provider: DictationHistoryProvider::Local,
        model_id: Some("parakeet-v3".into()),
        duration_seconds: 4.0,
        audio: None,
        starred: true,
        outcome: Some(DictationHistoryOutcome::Pasted),
    }
}

fn failed_item() -> DictationHistoryItem {
    DictationHistoryItem {
        id: "f1".into(),
        created_at: 1_764_579_600_000,
        status: DictationHistoryStatus::Failed,
        text: String::new(),
        raw_text: None,
        error: Some("Transcription took too long.".into()),
        provider: DictationHistoryProvider::Openai,
        model_id: Some("gpt-4o-transcribe".into()),
        duration_seconds: 65.0,
        audio: Some(DictationHistoryAudioMeta { mime_type: "audio/webm".into(), bytes: 1_000 }),
        starred: false,
        outcome: None,
    }
}

fn mount_list(
    items: Option<Vec<DictationHistoryItem>>,
    configure: impl FnOnce(&mut DictationHistoryState),
) -> Harness<Host> {
    let mut host = Host::default();
    host.state.items = items;
    configure(&mut host.state);
    let mut h = Harness::mount(host, list_view, (900.0, 600.0), false);
    h.settle();
    h
}

/// The text the row keyed `history-item-{id}` shows (`within(row)`).
fn row_text(h: &Harness<Host>, id: &str) -> String {
    text_content(h, &format!("history-item-{id}")).unwrap_or_default()
}

/// ts: the first read shows a loading placeholder, not an empty History
#[test]
fn the_first_read_shows_a_loading_placeholder_not_an_empty_history() {
    let h = mount_list(None, |_| {});
    let status = h.by_role("status", "Loading dictation history").expect("loading status");
    assert_eq!(status.info.role, "status");
    assert!(!has_text(&h, "No dictations yet"));
}

/// ts: an empty History explains what will appear there
#[test]
fn an_empty_history_explains_what_will_appear_there() {
    let h = mount_list(Some(Vec::new()), |_| {});
    assert!(has_text(&h, "No dictations yet"));
    assert!(h.by_role("list", "Dictation history").is_none());
}

/// ts: entries show their text or failure, and only entries with a recording offer Retry and Play
#[test]
fn entries_show_their_text_or_failure_and_only_entries_with_a_recording_offer_retry_and_play() {
    let h = mount_list(Some(vec![completed_item(), failed_item()]), |_| {});
    assert!(h.by_role("list", "Dictation history").is_some());
    assert_eq!(h.all_by_role("listitem").len(), 2);

    let done = row_text(&h, "c1");
    assert!(done.contains("Ship the Aiden build today."));
    assert!(!done.contains("Failed"));
    assert!(!done.contains("Retry transcription"));
    assert!(!done.contains("Play recording"));
    assert!(done.contains("Unstar"));
    assert!(crate::states(&h, "hist-star-c1").iter().any(|s| s == "pressed" || s == "checked"), "aria-pressed");

    let broken = row_text(&h, "f1");
    assert!(broken.contains("Failed"));
    assert!(broken.contains("Transcription took too long."));
    assert!(broken.contains("Retry transcription"));
    assert!(broken.contains("Play recording"));
    // A failure has no words to copy, so it offers no Copy at all.
    assert!(!broken.contains("Copy text"));
    assert!(done.contains("Copy text"));
}

/// ts: rows name the model people chose, not its id
#[test]
fn rows_name_the_model_people_chose_not_its_id() {
    let mut retired = completed_item();
    retired.id = "u1".into();
    retired.model_id = Some("retired-model".into());
    let h = mount_list(Some(vec![completed_item(), failed_item(), retired]), |s| {
        s.catalog = vec![ModelDisplayEntry { id: "parakeet-v3".into(), name: "Parakeet TDT 0.6B v3".into() }];
    });
    assert!(row_text(&h, "c1").contains("On-device · Parakeet TDT 0.6B v3 · 0:04"));
    assert!(row_text(&h, "f1").contains("OpenAI · GPT-4o Transcribe · 1:05"));
    // A model no longer in the catalog still says which one it was.
    assert!(row_text(&h, "u1").contains("On-device · retired-model"));
    assert!(!has_text(&h, "parakeet-v3"));
    assert!(!has_text(&h, "gpt-4o-transcribe"));
}

/// ts: the summary counts dictations and starred ones
#[test]
fn the_summary_counts_dictations_and_starred_ones() {
    assert_eq!(dictation_history_summary(&[completed_item()]), "1 dictation · 1 starred");
    let mut f2 = failed_item();
    f2.id = "f2".into();
    assert_eq!(dictation_history_summary(&[failed_item(), f2]), "2 dictations");
}

/// ts: row actions report the entry they belong to, and a busy entry can't be changed twice
#[test]
fn row_actions_report_the_entry_they_belong_to_and_a_busy_entry_cant_be_changed_twice() {
    let mut h = mount_list(Some(vec![failed_item()]), |s| {
        s.busy_ids.insert("f1".into());
        s.playing_id = Some("f1".into());
    });
    let stop = h.by_role("button", "Stop playback").expect("Stop playback");
    h.click_node(&stop);
    h.settle();
    assert!(is_disabled(&h, "hist-retry-f1"));
    assert!(is_disabled(&h, "hist-del-f1"));
    // Disabled actions don't fire.
    let _ = h.click("hist-retry-f1");
    let _ = h.click("hist-del-f1");
    h.settle();
    assert_eq!(h.state().actions, vec![DictationHistoryAction::Play("f1".into())]);
}

/// ts: History controls hide the recording and list rows while History is off
#[test]
fn history_controls_hide_the_recording_and_list_rows_while_history_is_off() {
    let mut host = Host::default();
    host.state.retention = DictationHistoryRetention::SevenDays;
    host.state.audio = DictationHistoryAudioPolicy::Failed;
    let mut h = Harness::mount(host, controls_view, (800.0, 600.0), false);
    h.settle();
    assert!(text_content(&h, "history-retention-trigger").is_some_and(|t| t.contains("Keep dictations")));
    assert!(text_content(&h, "history-audio-trigger").is_some_and(|t| t.contains("Keep recordings")));
    let open = h.by_role("button", "Open").expect("Open");
    h.click_node(&open);
    h.settle();
    assert_eq!(h.state().changes, vec!["open"]);

    h.update(|s, _| s.state.retention = DictationHistoryRetention::Off);
    h.settle();
    assert!(h.by_key("history-audio-trigger").is_none());
    assert!(h.by_role("button", "Open").is_none());
    assert!(has_text(&h, "New dictations aren’t saved"));
}

/// rust-only: Keep recordings states what each option keeps in its visible line
#[test]
fn keep_recordings_states_what_each_option_keeps_in_its_visible_line() {
    let mut host = Host::default();
    host.state.retention = DictationHistoryRetention::SevenDays;
    host.state.audio = DictationHistoryAudioPolicy::Failed;
    let mut h = Harness::mount(host, controls_view, (800.0, 600.0), false);
    h.settle();
    let row = text_content(&h, "history-audio-field").expect("Keep recordings row");
    assert!(
        row.contains(
            "Failed only keeps the audio of failed dictations so you can retry them. All keeps every recording, up to 1 GB."
        ),
        "{row}"
    );
}

// Component tests (not TS ports): React's row actions and "Clear all…" from
// `dictation-history-settings.tsx`, which its test file doesn't exercise.

/// React `RowAction`s are icon-only buttons; their words are accessible names, never drawn.
#[test]
fn row_actions_are_icon_buttons_named_for_assistive_technology() {
    let h = mount_list(Some(vec![completed_item(), failed_item()]), |_| {});
    for name in ["Copy text", "Retry transcription", "Play recording", "Unstar", "Star", "Delete"] {
        assert!(h.by_role("button", name).is_some(), "button {name:?}");
    }
    for word in ["Copy", "Retry", "Play", "Star", "Unstar", "Delete"] {
        assert!(h.elements().iter().all(|e| e.text.as_deref() != Some(word)), "{word:?} is drawn as text");
    }
}

fn sheet_view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    col().children(dictation_history_dialogs(
        &s.state,
        |h: &mut Host| &mut h.state,
        |h: &mut Host, action| match action {
            VoiceSpeechPageAction::HistoryItem(action) => h.actions.push(action),
            VoiceSpeechPageAction::HistoryOpen(open) => h.state.history_open = open,
            other => h.changes.push(format!("{other:?}")),
        },
        (900.0, 700.0),
        &aiden_ui::Motion::new(true),
        &p,
        &t,
    ))
}

fn mount_sheet(items: Vec<DictationHistoryItem>) -> Harness<Host> {
    let mut host = Host::default();
    host.state.items = Some(items);
    host.state.history_open = true;
    let mut h = Harness::mount(host, sheet_view, (900.0, 700.0), false);
    h.settle();
    h
}

/// "Clear all…" asks first; Cancel keeps everything, and Clear all asks the host to clear
/// while the confirmation stays open and busy (`keepOpenOnConfirm`, `busy={clearing}`).
#[test]
fn clear_all_asks_first_and_stays_busy_while_the_host_clears() {
    let mut h = mount_sheet(vec![completed_item(), failed_item()]);
    assert!(has_text(&h, "2 dictations · 1 starred"));
    assert!(h.by_role("alertdialog", "Clear dictation history?").is_none());
    crate::click_key(&mut h, "history-clear-all");
    assert!(h.by_role("alertdialog", "Clear dictation history?").is_some());
    assert!(has_text(&h, "Every saved dictation and recording on this device is deleted, starred ones included."));
    crate::click_key(&mut h, "history-clear-cancel");
    assert!(h.by_role("alertdialog", "Clear dictation history?").is_none());
    assert!(h.state().actions.is_empty());

    crate::click_key(&mut h, "history-clear-all");
    crate::click_key(&mut h, "history-clear-confirm");
    assert_eq!(h.state().actions, vec![DictationHistoryAction::ClearAll]);
    assert!(h.state().state.clearing && h.state().state.confirm_clear);
    // Busy: a second press doesn't clear twice, and Escape doesn't dismiss it.
    let _ = h.click("history-clear-confirm");
    h.press("Escape");
    h.settle();
    assert_eq!(h.state().actions.len(), 1);
    assert!(h.by_role("alertdialog", "Clear dictation history?").is_some());
}

/// The sheet is a dialog of its own: Close and Escape both close it.
#[test]
fn the_history_sheet_is_a_dialog_that_close_and_escape_close() {
    let mut h = mount_sheet(vec![completed_item()]);
    assert!(h.by_role("dialog", "Dictation history").is_some());
    crate::click_key(&mut h, "history-cancel");
    assert!(h.by_role("dialog", "Dictation history").is_none());
    h.update(|s, _| s.state.history_open = true);
    h.settle();
    h.press("Escape");
    h.settle();
    assert!(!h.state().state.history_open);
}

/// Turning History off asks first (`confirmOff`), then saves Off once.
#[test]
fn turning_history_off_asks_first() {
    let mut host = Host::default();
    host.state.confirm_off = true;
    let mut h = Harness::mount(host, sheet_view, (900.0, 700.0), false);
    h.settle();
    assert!(h.by_role("alertdialog", "Turn off dictation history?").is_some());
    crate::click_key(&mut h, "history-off-confirm");
    assert_eq!(h.state().changes, ["HistoryRetention(Off)"]);
    assert!(h.by_role("alertdialog", "Turn off dictation history?").is_none());
}

/// Rows say when each dictation was made, on this computer's clock.
#[test]
fn rows_say_when_each_dictation_was_made() {
    let mut silent = completed_item();
    silent.duration_seconds = 0.0;
    let h = mount_list(Some(vec![silent, failed_item()]), |s| s.utc_offset_ms = |_| -5 * 3_600_000);
    assert!(has_text(&h, "Dec 1, 2025, 4:30 AM · On-device · parakeet-v3"));
    assert!(row_text(&h, "f1").contains("Dec 1, 2025, 4:00 AM · OpenAI · GPT-4o Transcribe · 1:05"));
}

/// An empty History has nothing to clear, so it offers no "Clear all…".
#[test]
fn an_empty_history_offers_no_clear_all() {
    let h = mount_sheet(Vec::new());
    assert!(h.by_key("history-clear-all").is_none());
}

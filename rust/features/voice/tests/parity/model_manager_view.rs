//! port-of: renderer/components/settings/model-manager-view.test.tsx

use aiden_feature_voice::dialogs::delete_model_dialog;
use aiden_feature_voice::local_voice::{
    LocalVoiceAction, LocalVoiceBanners, LocalVoiceSettingsState, ModelDownloadPhase, ModelDownloadProgressView,
    local_voice_settings_view,
};
use aiden_rune_test::Harness;
use aiden_voice::local_speech::catalog::portable_speech_models;
use rune::{Cx, El};

use crate::local_voice_settings::catalog;
use crate::{click_key, test_look, text_content};

const VIEWPORT: (f32, f32) = (900.0, 4000.0);

#[derive(Default)]
struct Host {
    state: LocalVoiceSettingsState,
    actions: Vec<LocalVoiceAction>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    fn state(h: &mut Host) -> &mut LocalVoiceSettingsState {
        &mut h.state
    }
    let (motion, act) = (crate::motion(), |h: &mut Host, a| h.actions.push(a));
    let dialog = delete_model_dialog(&s.state, state, act, VIEWPORT, &motion, &p, &t);
    rune::col()
        .child(local_voice_settings_view(&s.state, state, act, LocalVoiceBanners::default(), &motion, &p, &t))
        .children(dialog)
}

/// `mount()`: the manager over `localModelsTestCatalog()` (nothing installed, no Apple silicon).
fn mount_with(configure: impl FnOnce(&mut LocalVoiceSettingsState)) -> Harness<Host> {
    let mut state = LocalVoiceSettingsState { models: catalog(&[], false), manager_open: true, ..Default::default() };
    configure(&mut state);
    let mut h = Harness::mount(Host { state, actions: Vec::new() }, view, VIEWPORT, false);
    h.settle();
    h
}

fn mount() -> Harness<Host> {
    mount_with(|_| {})
}

/// `within(card(name))`'s text.
fn card(h: &Harness<Host>, id: &str) -> String {
    text_content(h, &format!("model-row-{id}")).unwrap_or_else(|| panic!("card {id}"))
}

/// Whether `card` shows `word` as a whole text node (`getByText(word, { exact: true })`).
fn card_has_exact(h: &Harness<Host>, id: &str, word: &str) -> bool {
    let row = h.by_key(&format!("model-row-{id}")).expect("card");
    let prefix = row.info.path.clone();
    h.elements().iter().any(|e| e.text.as_deref() == Some(word) && e.path.starts_with(&prefix))
}

/// ts: each model row lists its languages and download size
#[test]
fn each_model_row_lists_its_languages_and_download_size() {
    let h = mount();
    assert!(card(&h, "sense-voice").contains("Chinese, Cantonese, English, Japanese, Korean"));
    assert!(card(&h, "parakeet-v3").contains("487 MB"));
}

/// ts: capability chips show auto-detection and translation
#[test]
fn capability_chips_show_auto_detection_and_translation() {
    let h = mount();
    assert!(card_has_exact(&h, "canary-180m-flash", "Translate"));
    assert!(!card_has_exact(&h, "canary-180m-flash", "Auto-detect"));
    assert!(card_has_exact(&h, "parakeet-v3", "Auto-detect"));
    assert!(!card_has_exact(&h, "parakeet-v3", "Translate"));
}

/// ts: every row credits its licence, with attribution when required
#[test]
fn every_row_credits_its_licence_with_attribution_when_required() {
    let h = mount();
    for spec in portable_speech_models() {
        assert!(card(&h, spec.id).contains("License: "), "{} licence line", spec.name);
    }
    assert!(card(&h, "sense-voice").contains("SenseVoice Small, Alibaba FunAudioLLM"));
}

/// Presses Download on `id`, then lets `localModels:progress` report `phase`.
fn download_then_progress(id: &str, phase: ModelDownloadPhase) -> Harness<Host> {
    let mut h = mount();
    click_key(&mut h, &format!("model-download-{id}"));
    assert_eq!(
        h.state().actions,
        vec![LocalVoiceAction::DownloadModel { model_id: id.to_owned(), select_after: false }]
    );
    assert!(card(&h, id).contains("Downloading…"));
    let id = id.to_owned();
    h.update(move |s, _| {
        s.state.progress.insert(id.clone(), ModelDownloadProgressView { percentage: 100, phase });
    });
    h.settle();
    h
}

/// ts: a download in its verification phase says it is verifying
#[test]
fn a_download_in_its_verification_phase_says_it_is_verifying() {
    let h = download_then_progress("canary-180m-flash", ModelDownloadPhase::Verify);
    let text = card(&h, "canary-180m-flash");
    assert!(text.contains("Verifying…"));
    assert!(!text.contains("Downloading…"));
}

/// ts: after verification, the download reports that it is installing
#[test]
fn after_verification_the_download_reports_that_it_is_installing() {
    let h = download_then_progress("canary-180m-flash", ModelDownloadPhase::Extract);
    let text = card(&h, "canary-180m-flash");
    assert!(text.contains("Installing…"));
    assert!(!text.contains("Downloading…") && !text.contains("Verifying…"));
}

// Component tests (not TS ports): the rest of `ModelManagerView`.

/// The search keeps models whose name or description matches, and says when none do.
#[test]
fn the_search_filters_models_by_name_or_description() {
    let mut h = mount_with(|s| s.query = rune::TextEdit::new("canary"));
    assert!(h.by_key("model-row-canary-180m-flash").is_some());
    assert!(h.by_key("model-row-parakeet-v3").is_none());
    assert!(h.by_role("searchbox", "Search models").is_some());
    h.update(|s, _| s.state.query = rune::TextEdit::new("no such model"));
    h.settle();
    assert!(crate::has_text(&h, "No models match “no such model”."));
    click_key(&mut h, "local-models-search-clear");
    assert!(h.state().state.query.text.is_empty());
    assert!(h.by_key("model-row-parakeet-v3").is_some());
}

/// A running download offers Cancel instead of Download, with its percentage while downloading.
#[test]
fn a_running_download_shows_its_percentage_and_can_be_cancelled() {
    let mut h = mount_with(|s| {
        s.downloading.push("parakeet-v3".into());
        s.progress.insert(
            "parakeet-v3".into(),
            ModelDownloadProgressView { percentage: 45, phase: ModelDownloadPhase::Download },
        );
    });
    assert!(card(&h, "parakeet-v3").contains("Downloading… 45%"));
    assert!(h.by_key("model-download-parakeet-v3").is_none());
    assert!(h.by_role("progressbar", "Downloading…").is_some(), "the bar is named for its phase");
    click_key(&mut h, "model-cancel-parakeet-v3");
    assert_eq!(h.state().actions, vec![LocalVoiceAction::CancelDownload("parakeet-v3".into())]);
}

/// Delete asks "Delete this model?" first; the active model offers no Use.
#[test]
fn deleting_a_model_asks_first_and_the_active_model_has_no_use_button() {
    let mut h = mount_with(|s| {
        s.models = catalog(&["parakeet-v3", "whisper-turbo"], false);
        s.selected_model_id = Some("parakeet-v3".into());
    });
    assert!(card_has_exact(&h, "parakeet-v3", "Active"));
    assert!(h.by_key("model-use-parakeet-v3").is_none());
    assert!(h.by_key("model-use-whisper-turbo").is_some());
    let delete =
        h.by_role("button", "Delete Whisper Large v3 Turbo").or_else(|| h.by_key("model-delete-whisper-turbo"));
    h.click_node(&delete.expect("delete button"));
    h.settle();
    assert!(h.by_role("alertdialog", "Delete this model?").is_some());
    assert!(h.state().actions.is_empty(), "nothing is deleted before confirming");
    click_key(&mut h, "model-delete-confirm");
    assert_eq!(h.state().actions, vec![LocalVoiceAction::DeleteModel("whisper-turbo".into())]);
    assert!(h.by_role("alertdialog", "Delete this model?").is_none());
}

/// Rust-only (React `busy[id] === "delete"`: the Delete icon button is disabled and shows a
/// spinning Loader2 until the delete settles; Trash2 is `text-status-red` at rest).
#[test]
fn a_model_being_deleted_shows_a_spinner_on_a_disabled_delete() {
    let h = mount_with(|s| {
        s.models = catalog(&["parakeet-v3", "whisper-turbo"], false);
        s.deleting = vec!["whisper-turbo".into()];
    });
    assert!(h.by_key("model-delete-whisper-turbo-spinner").is_some(), "the deleting model spins");
    let delete = h.by_key("model-delete-whisper-turbo").expect("Delete");
    assert!(!delete.info.focusable, "Delete is disabled while it runs");
    assert!(h.by_key("model-delete-parakeet-v3-spinner").is_none(), "other models keep their Trash2");
    assert!(h.by_key("model-delete-parakeet-v3").expect("Delete").info.focusable);
}

/// NOTE S-final3. Rust-only: the model manager with an installed ONNX model (SenseVoice, run by
/// the worker's sherpa-onnx engine) while another delete runs. Writes an offscreen render when
/// `AIDEN_SNAP_DIR` is set (the visual artefact for review).
#[test]
fn the_model_manager_lists_an_installed_onnx_model_beside_a_deleting_one() {
    let mut state = LocalVoiceSettingsState {
        models: catalog(&["sense-voice", "whisper-turbo"], false),
        manager_open: true,
        deleting: vec!["whisper-turbo".into()],
        ..Default::default()
    };
    state.manager_open = true;
    let mut h = Harness::mount(Host { state, actions: Vec::new() }, view, (900.0, 1400.0), false);
    h.settle();
    assert!(h.by_key("model-delete-sense-voice").expect("SenseVoice Delete").info.focusable);
    assert!(h.by_key("model-delete-whisper-turbo-spinner").is_some());
    // Its heading replaces the page's own (main's settings-page.test.tsx:695).
    let title = h.by_role("heading", "Transcription models").expect("the subpage heading");
    assert_eq!(title.info.level, Some(1));
    #[allow(
        clippy::disallowed_methods,
        reason = "opt-in offscreen review snapshot, read only by this test; the view never reads env"
    )]
    let snap_dir = std::env::var_os("AIDEN_SNAP_DIR");
    if let Some(dir) = snap_dir {
        let _ = h.snap_to(std::path::Path::new(&dir).join("model-manager-onnx.png"));
    }
}

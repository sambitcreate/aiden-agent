//! port-of: renderer/components/settings/harness-runtime-section.test.tsx

use aiden_acp::shared::{AcpHarnessInstallPhase, AcpHarnessRuntimeStatus, AcpHarnessRuntimeView, AcpHarnessStatus};
use aiden_feature_providers::Look;
use aiden_feature_providers::fake::FakeProvidersHost;
use aiden_feature_providers::harness_runtime::{
    HARNESS_BUSY_REASON_KEY, HARNESS_CANCEL_KEY, HARNESS_CHECKING_KEY, HARNESS_INSTALL_KEY, HARNESS_LIVE_KEY,
    HARNESS_LOAD_ERROR_KEY, HARNESS_PROGRESS_KEY, HARNESS_REMOVE_KEY, HARNESS_RETRY_STATUS_KEY, HARNESS_SECTION_KEY,
    HARNESS_SUMMARY_KEY, HarnessRuntimeUi, RuntimeFocusTarget, harness_runtime_section, runtime_focus_target,
};
use aiden_feature_providers::host::BuiltinSetupUi;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{a11y_field, states};

fn section_view(s: &FakeProvidersHost, _: &mut Cx<FakeProvidersHost>) -> El {
    let look = Look::fallback(false);
    let default_ui = HarnessRuntimeUi::default();
    let ui = s.ui.builtin.as_ref().map(|b| &b.harness).unwrap_or(&default_ui);
    let can_retry = s.load_failed;
    rune::el().w_full().h_full().fill(look.p.window_base).child(harness_runtime_section::<FakeProvidersHost>(
        "antigravity",
        "Google Antigravity",
        ui,
        can_retry,
        &look,
    ))
}

fn render_section(runtime: AcpHarnessRuntimeView, busy: bool, publisher: Option<&str>) -> Harness<FakeProvidersHost> {
    let status = AcpHarnessStatus {
        provider_id: "antigravity".to_owned(),
        publisher: publisher.map(str::to_owned),
        runtime,
        signed_in: false,
        busy,
    };
    mount_section(Some(status), None, false)
}

fn mount_section(
    status: Option<AcpHarnessStatus>,
    load_error: Option<&str>,
    can_retry_load: bool,
) -> Harness<FakeProvidersHost> {
    let mut host = FakeProvidersHost::default();
    host.load_failed = can_retry_load;
    host.ui.builtin = Some(BuiltinSetupUi {
        harness: HarnessRuntimeUi { status, load_error: load_error.map(str::to_owned), ..HarnessRuntimeUi::default() },
        ..BuiltinSetupUi::default()
    });
    let mut h = Harness::mount(host, section_view, (600.0, 400.0), false);
    h.settle();
    h
}

fn visible_texts(h: &Harness<FakeProvidersHost>) -> Vec<String> {
    h.elements().iter().filter(|e| e.key.as_deref() != Some(HARNESS_LIVE_KEY)).filter_map(|e| e.text.clone()).collect()
}

/// The accessibility-tree node whose author key is `key` (or ends with `/key`).
fn find_a11y_by_key<'a>(node: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    let matches = node
        .get("key")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|k| k == key || k.ends_with(&format!("/{key}")));
    if matches {
        return Some(node);
    }
    node.get("children")?.as_array()?.iter().find_map(|child| find_a11y_by_key(child, key))
}

fn all_text(h: &Harness<FakeProvidersHost>) -> String {
    visible_texts(h).join("\n")
}

/// ts: before installing, the size, source and consent are stated next to Install
#[test]
fn before_installing_the_size_source_and_consent_are_stated_next_to_install() {
    let mut runtime = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled);
    runtime.version = Some("1.3.0".to_owned());
    runtime.download_bytes = Some(111_456_962);
    runtime.required_bytes = Some(900_000_000);
    runtime.download_host = Some("dl.google.com".to_owned());
    let h = render_section(runtime, false, Some("Google"));
    let text = all_text(&h);
    assert!(
        text.contains("runs on Google's own agent runtime. Installing downloads 111 MB from dl.google.com and needs about 900 MB free."),
        "{text}"
    );
    assert!(text.contains("Nothing is downloaded until you choose Install."), "{text}");
    let install = h.by_key(HARNESS_INSTALL_KEY).expect("Install button present");
    assert_eq!(install.info.label.as_deref(), Some("Install Google Antigravity"));
    assert!(h.all_by_role("progressbar").is_empty());
}

/// ts: installing shows determinate progress and a cancel action, but no install button
#[test]
fn installing_shows_determinate_progress_and_a_cancel_action_but_no_install_button() {
    let mut runtime = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
    runtime.phase = Some(AcpHarnessInstallPhase::Downloading);
    runtime.received_bytes = Some(55_000_000);
    runtime.total_bytes = Some(110_000_000);
    let h = render_section(runtime, false, Some("Google"));
    let bars = h.all_by_role("progressbar");
    assert_eq!(bars.len(), 1);
    // `aria-valuenow="50"` on the progressbar: the accessibility node's range value.
    let a11y = h.a11y();
    let bar = find_a11y_by_key(&a11y, HARNESS_PROGRESS_KEY).expect("progressbar in the accessibility tree");
    assert_eq!(bar.get("range").and_then(|r| r.get(0)).and_then(serde_json::Value::as_f64), Some(50.0), "{bar}");
    let cancel = h.by_key(HARNESS_CANCEL_KEY).expect("Cancel button present");
    assert_eq!(cancel.info.label.as_deref(), Some("Cancel installation"));
    assert!(h.by_key(HARNESS_INSTALL_KEY).is_none());
}

/// ts: an installed runtime can be removed, except while chats are using it
#[test]
fn an_installed_runtime_can_be_removed_except_while_chats_are_using_it() {
    let mut runtime = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installed);
    runtime.version = Some("1.3.0".to_owned());
    let idle = render_section(runtime.clone(), false, Some("Google"));
    assert!(all_text(&idle).contains("Version 1.3.0 installed."));
    assert!(idle.by_key(HARNESS_REMOVE_KEY).is_some());
    assert!(!states(&idle, HARNESS_REMOVE_KEY).iter().any(|s| s == "disabled"));
    assert!(!all_text(&idle).contains("Stop running"));

    let busy = render_section(runtime, true, Some("Google"));
    assert!(states(&busy, HARNESS_REMOVE_KEY).iter().any(|s| s == "disabled"));
    assert_eq!(
        a11y_field(&busy, HARNESS_REMOVE_KEY, "description").as_deref(),
        Some("Stop running Google Antigravity chats first.")
    );
    let reason = busy.by_key(HARNESS_BUSY_REASON_KEY).expect("visible busy reason");
    assert_eq!(reason.info.text.as_deref(), Some("Stop running Google Antigravity chats first."));
    assert!(a11y_field(&busy, HARNESS_REMOVE_KEY, "tooltip").is_none());
}

/// ts: unsupported computers get an explanation and no actions; failures offer a retry
#[test]
fn unsupported_computers_get_an_explanation_and_no_actions_failures_offer_a_retry() {
    let mut unsupported_rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Unsupported);
    unsupported_rt.message = Some("Google does not publish this runtime for this computer.".to_owned());
    let unsupported = render_section(unsupported_rt, false, Some("Google"));
    assert!(all_text(&unsupported).contains("does not publish this runtime"));
    assert!(unsupported.all_by_role("button").is_empty());

    let mut failed_rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Failed);
    failed_rt.message = Some("Installation cancelled. Nothing was changed.".to_owned());
    failed_rt.download_bytes = Some(1);
    failed_rt.required_bytes = Some(2);
    let failed = render_section(failed_rt, false, Some("Google"));
    assert!(all_text(&failed).contains("Installation cancelled"));
    assert_eq!(failed.by_key(HARNESS_INSTALL_KEY).unwrap().info.label.as_deref(), Some("Retry installation"));

    let mut update_rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::UpdateAvailable);
    update_rt.installed_version = Some("1.2.1".to_owned());
    update_rt.version = Some("1.3.0".to_owned());
    update_rt.download_bytes = Some(1);
    update_rt.required_bytes = Some(2);
    let update = render_section(update_rt, false, Some("Google"));
    assert_eq!(update.by_key(HARNESS_INSTALL_KEY).unwrap().info.label.as_deref(), Some("Update Google Antigravity"));
}

/// ts: when an action unmounts, focus moves to the control that replaced it
#[test]
fn when_an_action_unmounts_focus_moves_to_the_control_that_replaced_it() {
    let mut installing = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
    installing.phase = Some(AcpHarnessInstallPhase::Downloading);
    assert_eq!(runtime_focus_target(&installing, false), RuntimeFocusTarget::Cancel);

    let mut failed = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Failed);
    failed.message = Some("Installation cancelled.".to_owned());
    assert_eq!(runtime_focus_target(&failed, false), RuntimeFocusTarget::Install);
    assert_eq!(
        runtime_focus_target(&AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled), false),
        RuntimeFocusTarget::Install
    );
    assert_eq!(
        runtime_focus_target(&AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::UpdateAvailable), false),
        RuntimeFocusTarget::Install
    );

    let installed = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installed);
    assert_eq!(runtime_focus_target(&installed, false), RuntimeFocusTarget::Remove);
    assert_eq!(runtime_focus_target(&installed, true), RuntimeFocusTarget::Keep);

    assert_eq!(
        runtime_focus_target(&AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Unsupported), false),
        RuntimeFocusTarget::Section
    );
}

/// ts: the section can hold focus itself when it has no action left to offer
#[test]
fn the_section_can_hold_focus_itself_when_it_has_no_action_left_to_offer() {
    let mut rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Unsupported);
    rt.message = Some("Not available for this computer.".to_owned());
    let h = render_section(rt, false, Some("Google"));
    let group = h.by_key(HARNESS_SECTION_KEY).expect("section group");
    assert_eq!(group.info.role, "group");
    assert!(group.info.focusable);
}

/// ts: a status read that fails says so and offers a retry instead of checking forever
#[test]
fn a_status_read_that_fails_says_so_and_offers_a_retry_instead_of_checking_forever() {
    let checking = mount_section(None, None, false);
    assert_eq!(
        checking.by_key(HARNESS_CHECKING_KEY).and_then(|e| e.info.text.clone()).as_deref(),
        Some("Checking the Google Antigravity runtime…")
    );
    assert!(checking.all_by_role("button").is_empty());

    let failed = mount_section(None, Some("The app is restarting."), true);
    let alert = failed.by_key(HARNESS_LOAD_ERROR_KEY).expect("load error alert");
    assert_eq!(alert.info.role, "alert");
    assert_eq!(
        alert.info.text.as_deref(),
        Some("Couldn't check the Google Antigravity runtime. The app is restarting.")
    );
    let retry = failed.by_key(HARNESS_RETRY_STATUS_KEY).expect("Try again button");
    assert_eq!(retry.info.label.as_deref(), Some("Try again"));
    assert!(failed.by_key(HARNESS_CHECKING_KEY).is_none());
}

/// ts: the install disclosure names only the publisher and host the runtime reported
#[test]
fn the_install_disclosure_names_only_the_publisher_and_host_the_runtime_reported() {
    let mut other_rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled);
    other_rt.download_bytes = Some(50_000_000);
    other_rt.required_bytes = Some(200_000_000);
    other_rt.download_host = Some("downloads.example.dev".to_owned());
    let other = render_section(other_rt, false, Some("Example Labs"));
    let other_text = all_text(&other);
    assert!(
        other_text.contains(
            "runs on Example Labs's own agent runtime. Installing downloads 50 MB from downloads.example.dev and needs about 200 MB free."
        ),
        "{other_text}"
    );
    assert!(!other_text.contains("Google's"));
    assert!(!other_text.contains("dl.google.com"));
    assert!(!other_text.contains("from Google"));

    let unknown =
        render_section(AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled), false, None);
    let unknown_text = all_text(&unknown);
    assert!(
        unknown_text.contains(
            "runs on its own agent runtime. Installing downloads it. Nothing is downloaded until you choose Install."
        ),
        "{unknown_text}"
    );
}

/// ts: phases without a percentage name the phase instead of drawing a bar that looks finished
#[test]
fn phases_without_a_percentage_name_the_phase_instead_of_drawing_a_bar_that_looks_finished() {
    for phase in [
        AcpHarnessInstallPhase::Verifying,
        AcpHarnessInstallPhase::Extracting,
        AcpHarnessInstallPhase::Validating,
        AcpHarnessInstallPhase::Activating,
    ] {
        let mut rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
        rt.phase = Some(phase);
        let h = render_section(rt, false, Some("Google"));
        assert!(h.all_by_role("progressbar").is_empty(), "{phase:?}");
        assert_eq!(h.by_key(HARNESS_CANCEL_KEY).unwrap().info.label.as_deref(), Some("Cancel installation"));
    }
    let mut verifying = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
    verifying.phase = Some(AcpHarnessInstallPhase::Verifying);
    let h = render_section(verifying, false, Some("Google"));
    assert_eq!(
        h.by_key(HARNESS_SUMMARY_KEY).and_then(|e| e.info.text.clone()).as_deref(),
        Some("Checking the download…")
    );

    let mut downloading_no_total = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
    downloading_no_total.phase = Some(AcpHarnessInstallPhase::Downloading);
    let h2 = render_section(downloading_no_total, false, Some("Google"));
    assert!(h2.all_by_role("progressbar").is_empty());
}

/// ts: screen readers hear each install phase in the same words the summary shows
#[test]
fn screen_readers_hear_each_install_phase_in_the_same_words_the_summary_shows() {
    let announced = |phase: Option<AcpHarnessInstallPhase>| -> String {
        let mut rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing);
        rt.phase = phase;
        rt.received_bytes = Some(1);
        rt.total_bytes = Some(2);
        let h = render_section(rt, false, Some("Google"));
        h.by_key(HARNESS_LIVE_KEY).and_then(|e| e.info.text.clone()).expect("live region text")
    };
    assert_eq!(announced(Some(AcpHarnessInstallPhase::Verifying)), "Google Antigravity: Checking the download");
    assert_eq!(
        announced(Some(AcpHarnessInstallPhase::Validating)),
        "Google Antigravity: Starting it once to confirm it works"
    );
    assert_eq!(announced(Some(AcpHarnessInstallPhase::Activating)), "Google Antigravity: Finishing");
    assert_eq!(announced(None), "Google Antigravity: Installing");
    assert_eq!(announced(Some(AcpHarnessInstallPhase::Downloading)), "Google Antigravity: Downloading");
}

/// ts: before installing, the download size is stated once
#[test]
fn before_installing_the_download_size_is_stated_once() {
    let mut rt = AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled);
    rt.download_bytes = Some(111_456_962);
    rt.required_bytes = Some(900_000_000);
    rt.download_host = Some("dl.google.com".to_owned());
    let h = render_section(rt, false, Some("Google"));
    let visible = all_text(&h);
    assert_eq!(visible.matches("111 MB").count(), 1, "{visible}");
    assert_eq!(h.by_key(HARNESS_SUMMARY_KEY).and_then(|e| e.info.text.clone()).as_deref(), Some("Not installed."));
}

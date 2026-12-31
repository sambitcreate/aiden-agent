//! port-of: renderer/components/settings/subagent-watchdog-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::subagents::{
    AgentApprovalStatus, ApproveWatchdogRequest, RevokeWatchdogRequest, WatchdogGuidanceItem, WatchdogGuidanceListView,
    watchdog_page,
};
use aiden_json::{Value, json};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};

use crate::{has_text, states};

fn digest_a() -> String {
    std::iter::repeat_n('a', 64).collect()
}

fn initial_guidance() -> WatchdogGuidanceListView {
    WatchdogGuidanceListView {
        enabled: true,
        trust_store_error: None,
        items: vec![WatchdogGuidanceItem {
            id: "ws-1:.aiden/WATCHDOG.md".to_owned(),
            workspace_id: "ws-1".to_owned(),
            workspace_name: "Core".to_owned(),
            workspace_root: "/tmp/ws-core".to_owned(),
            relative_path: ".aiden/WATCHDOG.md".to_owned(),
            status: AgentApprovalStatus::WaitingForApproval,
            digest: Some(digest_a()),
            preview: Some("# Rules\n- Verify auth guards.".to_owned()),
            error: None,
        }],
    }
}

fn mount_watchdog() -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::SubagentWatchdog);
    host.subagent_watchdog_guidance = initial_guidance();
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(watchdog_page(s, &look))
    }
    Harness::mount(host, view, (960.0, 2400.0), false)
}

/// The review cadence cards are one `RadioGroup`: arrows choose, and the chosen card saves nothing.
/// Turning the watchdog off leaves the guidance it opened on the page.
#[test]
fn the_cadence_cards_take_the_arrow_keys_and_the_guidance_stays_open() {
    let mut h = mount_watchdog();
    h.update(|host, _| host.subagent_watchdog_guidance.items.clear());
    let watchdog = h.by_role("switch", "Enable second-model watchdog").expect("watchdog switch");
    h.click_node(&watchdog);
    h.settle();
    assert!(h.click("watchdog-cadence-boundary"));
    assert_eq!(h.state().subagent_watchdog_saves.len(), 1, "the chosen card saves nothing");
    h.focus("watchdog-cadence-boundary");
    h.press("ArrowDown");
    h.settle();
    assert_eq!(h.state().subagent_watchdog_saves.last(), Some(&Some(json!({ "enabled": true, "cadence": "mid_run" }))));
    assert_eq!(h.focused().as_deref(), Some("watchdog-cadence-mid_run"));

    let guidance = GUIDANCE_KEY;
    assert!(states(&h, guidance).iter().any(|s| s == "expanded"));
    let watchdog = h.by_role("switch", "Enable second-model watchdog").expect("watchdog switch");
    h.click_node(&watchdog);
    h.settle();
    assert!(states(&h, guidance).iter().any(|s| s == "expanded"));
}

/// rust-only: a case main had until v0.75.0, "renders LSP pre-pass on and watchdog off by default, toggles settings via settings:setSubagentWatchdog, and switches to mid_run cadence"
#[test]
fn renders_lsp_prepass_on_and_watchdog_off_by_default_toggles_and_switches_to_mid_run_cadence() {
    let mut h = mount_watchdog();
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        let _ = h.snap_to(std::path::Path::new(dir).join("settings-subagent-watchdog-light.png"));
    }

    let lsp_switch = h.by_role("switch", "Workspace LSP pre-pass").expect("LSP pre-pass switch");
    let watchdog_switch =
        h.by_role("switch", "Enable second-model watchdog").expect("Enable second-model watchdog switch");

    assert!(states(&h, lsp_switch.key()).iter().any(|s| s == "checked"));
    assert!(!states(&h, watchdog_switch.key()).iter().any(|s| s == "checked"));
    // #1131: model, effort, cadence, and fail-closed controls stay hidden while watchdog is off.
    assert!(h.by_role("switch", "Fail closed if watchdog is unavailable").is_none());
    assert!(h.by_role("radio", "Mid-run and completion").is_none());

    // Enable watchdog -> dedicated settings:setSubagentWatchdog channel and gated controls appear.
    h.click_node(&watchdog_switch);
    assert_eq!(h.state().subagent_watchdog_saves.len(), 1);
    assert_eq!(h.state().subagent_watchdog_saves[0], Some(json!({ "enabled": true })));
    assert!(h.state().settings_saves.is_empty());
    let fail_closed_switch = h.by_role("switch", "Fail closed if watchdog is unavailable").expect("Fail closed switch");
    assert!(!states(&h, fail_closed_switch.key()).iter().any(|s| s == "checked"));

    // Switch cadence to mid_run -> reveals numeric interval input and persists cadence.
    let mid_run_radio = h.by_role("radio", "Mid-run and completion").expect("Mid-run radio");
    h.click_node(&mid_run_radio);
    assert_eq!(h.state().subagent_watchdog_saves.len(), 2);
    assert_eq!(h.state().subagent_watchdog_saves[1], Some(json!({ "enabled": true, "cadence": "mid_run" })));

    // `fireEvent.change(findByLabelText("Mid-run interval"), "5")` then `fireEvent.blur`.
    let interval_input = h.by_name("Mid-run interval").expect("Mid-run interval input");
    h.click_node(&interval_input);
    h.press("cmd+a");
    h.type_text("5");
    assert_eq!(h.state().subagent_watchdog_saves.len(), 2);
    let lsp_key = h.by_role("switch", "Workspace LSP pre-pass").expect("LSP switch").key().to_owned();
    h.focus(&lsp_key);
    assert_eq!(h.state().subagent_watchdog_saves.len(), 3);
    assert_eq!(
        h.state().subagent_watchdog_saves[2],
        Some(json!({ "enabled": true, "cadence": "mid_run", "midRunEveryToolCalls": 5 }))
    );
}

/// rust-only: a case main had until v0.75.0, "inspects WATCHDOG.md SHA-256 digest in ApprovalCodeWell dialog, submits exact digest to approve, and revokes"
#[test]
fn inspects_watchdog_md_sha256_digest_in_dialog_submits_exact_digest_to_approve_and_revokes() {
    let mut h = mount_watchdog();
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        std::fs::create_dir_all(dir).expect("AIDEN_SNAP_DIR is creatable");
        let _ = h.snap_to(std::path::Path::new(dir).join("settings-subagent-watchdog-light.png"));
    }
    let digest = digest_a();

    let inspect_btn =
        h.by_role("button", "Inspect & approve .aiden/WATCHDOG.md for Core").expect("Inspect & approve button");
    h.click_node(&inspect_btn);

    assert!(has_text(&h, &digest));
    assert!(has_text(&h, "Verify auth guards"));

    let confirm_btn = h.by_role("button", "Approve digest").expect("Approve digest button");
    h.click_node(&confirm_btn);

    assert_eq!(h.state().subagent_watchdog_approvals.len(), 1);
    assert_eq!(
        h.state().subagent_watchdog_approvals[0],
        ApproveWatchdogRequest {
            workspace_id: "ws-1".to_owned(),
            relative_path: ".aiden/WATCHDOG.md".to_owned(),
            expected_digest: digest.clone(),
        }
    );

    let revoke_btn = h.by_role("button", "Revoke .aiden/WATCHDOG.md for Core").expect("Revoke button");
    h.click_node(&revoke_btn);
    assert_eq!(h.state().subagent_watchdog_revocations.len(), 1);
    assert_eq!(
        h.state().subagent_watchdog_revocations[0],
        RevokeWatchdogRequest {
            workspace_id: "ws-1".to_owned(),
            relative_path: ".aiden/WATCHDOG.md".to_owned(),
            digest: Some(digest),
        }
    );
}

/// Disabling the watchdog hides its gated controls while preserving stored preferences in JSON (#1131).
#[test]
fn disabling_watchdog_hides_controls_and_preserves_stored_preferences() {
    let mut host = FakeSettingsHost::new(SettingsSection::SubagentWatchdog).with_settings(&json!({
        "subagentWatchdog": {
            "enabled": true,
            "model": "anthropic/claude-sonnet-4",
            "effort": "high",
            "cadence": "mid_run",
            "midRunEveryToolCalls": 12,
            "failClosedOnError": true
        }
    }));
    host.subagent_watchdog_guidance = initial_guidance();
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(watchdog_page(s, &look))
    }
    let mut h = Harness::mount(host, view, (960.0, 2400.0), false);
    assert!(h.by_role("switch", "Fail closed if watchdog is unavailable").is_some());

    let toggle = h.by_role("switch", "Enable second-model watchdog").expect("watchdog switch");
    h.click_node(&toggle);
    h.settle();

    assert!(h.by_role("switch", "Fail closed if watchdog is unavailable").is_none());
    assert!(h.by_role("radio", "Mid-run and completion").is_none());
    assert_eq!(
        h.state().subagent_watchdog_saves.last().cloned(),
        Some(Some(json!({
            "model": "anthropic/claude-sonnet-4",
            "effort": "high",
            "cadence": "mid_run",
            "midRunEveryToolCalls": 12,
            "failClosedOnError": true
        })))
    );
}

/// The workspace guidance fold.
const GUIDANCE_KEY: &str = "watchdog-guidance";

fn mount_with(settings: Value, items: Vec<WatchdogGuidanceItem>) -> Harness<FakeSettingsHost> {
    let mut host = FakeSettingsHost::new(SettingsSection::SubagentWatchdog).with_settings(&settings);
    host.subagent_watchdog_guidance = WatchdogGuidanceListView { enabled: true, trust_store_error: None, items };
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        col().w_full().fill(look.p.window_base).padding(24.0).child(watchdog_page(s, &look))
    }
    Harness::mount(host, view, (960.0, 2400.0), false)
}

fn guidance_open(h: &Harness<FakeSettingsHost>) -> bool {
    states(h, GUIDANCE_KEY).iter().any(|s| s == "expanded")
}

/// The guidance fold's row as a screen reader names it: title, summary and badge.
fn guidance_name(h: &Harness<FakeSettingsHost>) -> String {
    h.by_key(GUIDANCE_KEY).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

/// ts: gates disabled watchdog controls by default, reveals them when enabled, preserves saved values across toggles, and switches to mid_run cadence
#[test]
fn gates_disabled_watchdog_controls_and_preserves_saved_values_across_toggles() {
    let saved = json!({ "enabled": true, "cadence": "mid_run", "midRunEveryToolCalls": 5 });
    let mut h = mount_with(json!({}), Vec::new());
    assert!(!guidance_open(&h));
    assert!(guidance_name(&h).contains("No workspace files found"));
    for (role, name) in [
        ("combobox", "Watchdog model"),
        ("combobox", "Watchdog reasoning effort"),
        ("radio", "Completion boundary only"),
        ("switch", "Fail closed if watchdog is unavailable"),
    ] {
        assert!(h.by_role(role, name).is_none(), "{name} waits for the watchdog");
    }

    let mut h2 = mount_with(json!({ "subagentWatchdog": saved.clone() }), Vec::new());
    let toggle = h2.by_role("switch", "Enable second-model watchdog").expect("the switch");
    assert!(h2.by_role("combobox", "Watchdog model").is_some());
    h2.click_node(&toggle);
    assert_eq!(
        h2.state().subagent_watchdog_saves.last(),
        Some(&Some(json!({ "cadence": "mid_run", "midRunEveryToolCalls": 5 })))
    );
    assert!(h2.by_name("Mid-run interval").is_none());
    h2.click_node(&toggle);
    assert_eq!(h2.state().subagent_watchdog_saves.last(), Some(&Some(saved)));
    assert_eq!(h2.by_name("Mid-run interval").and_then(|n| crate::field(&h2, n.key(), "value")).as_deref(), Some("5"));

    let toggle = h.by_role("switch", "Enable second-model watchdog").expect("the switch");
    h.click_node(&toggle);
    assert!(h.by_role("combobox", "Watchdog reasoning effort").is_some());
}

/// ts: auto-opens WATCHDOG.md guidance disclosure with warning badge when a file awaits approval, inspects SHA-256 digest, approves, and revokes
#[test]
fn auto_opens_guidance_with_a_badge_when_a_file_awaits_approval_and_keeps_revoke_outside_the_fold() {
    let mut h = mount_watchdog();
    assert!(guidance_open(&h));
    let name = guidance_name(&h);
    assert!(name.contains("1 needs approval") && name.contains("Needs approval"), "{name}");
    let inspect = h.by_role("button", "Inspect & approve .aiden/WATCHDOG.md for Core").expect("Inspect & approve");
    h.click_node(&inspect);
    let approve = h.by_role("button", "Approve digest").expect("Approve digest");
    h.click_node(&approve);
    h.settle();
    assert!(guidance_name(&h).contains("1 approved"));
    assert!(has_text(&h, "All workspace WATCHDOG.md files are approved."));
    // The fold stays open once nothing needs a look (main's renderer/components/ui-core.tsx:705-709).
    assert!(guidance_open(&h));
    // Revoking is destructive, so it stays visible outside the fold.
    let revoke = h.by_role("button", "Revoke .aiden/WATCHDOG.md for Core").expect("Revoke");
    h.click_node(&revoke);
    assert_eq!(h.state().subagent_watchdog_revocations.len(), 1);
}

/// ts: auto-opens guidance disclosure with badges for changed and invalid WATCHDOG.md files
#[test]
fn auto_opens_guidance_with_badges_for_changed_and_invalid_files() {
    let mut changed = initial_guidance().items;
    changed[0].status = AgentApprovalStatus::Changed;
    let h = mount_with(json!({}), changed);
    assert!(guidance_open(&h));
    let name = guidance_name(&h);
    assert!(name.contains("1 changed on disk") && name.contains("Changed on disk"), "{name}");
    assert!(h.by_role("button", "Review update for .aiden/WATCHDOG.md for Core").is_some());

    let mut invalid = initial_guidance().items;
    invalid[0].status = AgentApprovalStatus::Invalid;
    invalid[0].error = Some("Malformed frontmatter.".to_owned());
    let h = mount_with(json!({}), invalid);
    assert!(guidance_open(&h));
    let name = guidance_name(&h);
    assert!(name.contains("1 invalid") && name.contains("Invalid"), "{name}");
    assert!(has_text(&h, "Malformed frontmatter."));
    assert!(h.by_role("button", "Inspect & approve .aiden/WATCHDOG.md for Core").is_none());
}

/// ts: keeps watchdog authority copy and digest approval visible on the page
#[test]
fn keeps_watchdog_authority_copy_and_digest_approval_visible_on_the_page() {
    let h = mount_with(json!({ "subagentWatchdog": { "enabled": true } }), Vec::new());
    assert!(has_text(&h, "without bypassing approvals"));
    assert_eq!(crate::texts(&h).iter().filter(|t| t.contains("Off by default")).count(), 2);
    assert!(has_text(&h, "Files stay ignored until you inspect and approve their exact SHA-256 digest"));
    assert!(has_text(&h, "Each file needs digest approval before use"));
}

/// ts: opens InfoHint tooltips for deterministic verification, second-model watchdog, fail-closed behavior, and digest approval
#[test]
fn opens_info_hint_tooltips_for_every_watchdog_topic() {
    let mut h = mount_with(json!({ "subagentWatchdog": { "enabled": true } }), initial_guidance().items);
    for (topic, says) in [
        ("deterministic verification", "zero model calls"),
        ("second-model watchdog", "workspace subagents only"),
        ("fail-closed behavior", "deterministic LSP"),
        ("WATCHDOG.md digest approval", "SHA-256 digest"),
    ] {
        let hint = h.by_role("button", &format!("About {topic}")).unwrap_or_else(|| panic!("About {topic}"));
        h.focus(hint.key());
        h.press("Enter");
        h.settle();
        let tip = h.all_by_role("tooltip").iter().map(|tip| crate::text_under(&h, tip)).collect::<String>();
        assert!(tip.contains(says), "{topic}: {tip}");
        h.press("Escape");
        h.settle();
        assert!(h.all_by_role("tooltip").is_empty(), "{topic}");
    }
}

/// rust-only: a change that does not save stays in the page's banner, and Retry puts it into the settings as they
/// are then; an interval outside its limits is said under its field, and leaving the page forgets it
#[test]
fn a_failed_change_waits_for_retry_and_a_wrong_interval_is_said_under_its_field() {
    let mut h = mount_watchdog();
    h.update(|s, _| s.fail_subagent_save = Some("disk full".to_owned()));
    assert!(h.click("watchdog-lsp-switch"));
    h.settle();
    assert!(crate::has_text(&h, "Could not save Workspace LSP pre-pass. disk full"));
    assert!(states(&h, "watchdog-lsp-switch").iter().any(|s| s == "checked"), "the switch shows what is saved");

    h.update(|s, _| s.fail_subagent_save = None);
    assert!(h.click("watchdog-enable-switch"));
    h.settle();
    assert!(crate::has_text(&h, "Could not save Workspace LSP pre-pass."), "another save does not hide it");
    assert!(h.click("settings-save-banner-subagent-watchdog-retry"));
    h.settle();
    assert!(!crate::has_text(&h, "Could not save"));
    assert_eq!(
        h.state().subagent_watchdog_saves.last(),
        Some(&Some(json!({ "enabled": true, "lspPrepass": false }))),
        "Retry keeps the change saved in between"
    );

    assert!(h.click("watchdog-cadence-mid_run"));
    h.settle();
    let saves = h.state().subagent_watchdog_saves.len();
    let input = h.by_name("Mid-run interval").expect("Mid-run interval input");
    h.click_node(&input);
    h.press("cmd+a");
    h.type_text("0");
    h.focus("watchdog-lsp-switch");
    h.settle();
    let wrong = h.state().ui.subagents.mid_run_interval_error.expect("the interval's error");
    assert!(crate::has_text(&h, wrong));
    assert_eq!(h.state().subagent_watchdog_saves.len(), saves, "nothing was saved");
    h.update(|s, _| aiden_feature_settings::shell::enter_section(s, SettingsSection::Memory));
    assert!(h.state().ui.subagents.mid_run_interval_error.is_none());
}

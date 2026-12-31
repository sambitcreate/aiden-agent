//! port-of: renderer/components/settings/approval-mode-settings.test.tsx

use aiden_approvals::approval_rules::{ApprovalRuleDecision, ApprovalRuleRowRef};
use aiden_approvals::rules_page::{ApprovalRuleRow, ApprovalRuleRowGroup, ApprovalRuleRowScope};
use aiden_core::Platform;
use aiden_feature_settings::Look;
use aiden_feature_settings::approvals::{
    ADVANCED_GROUP_KEY, BOT_MESSAGING_KEY, CHILD_CHATS_KEY, GOT_IT_KEY, LEGACY_ROUTINES_KEY, MODE_GROUP_KEY, NOTE_KEY,
    WORKSPACE_APPROVALS_KEY, WorkspaceApprovalHost, workspace_approval_fields,
};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::shell::{CONTENT_KEY, open_section};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use aiden_settings_core::section::settings_location;
use rune::{Cx, El, col};
use serde_json::json;

use crate::{a11y_node, checked_in, has_text, mount_approvals, radios_in};

fn host(settings: serde_json::Value) -> FakeSettingsHost {
    let value = aiden_json::Value::from(settings);
    FakeSettingsHost::new(SettingsSection::Approvals).with_settings(&value)
}

fn saves(h: &Harness<FakeSettingsHost>) -> Vec<serde_json::Value> {
    h.state().settings_saves.iter().map(|v| serde_json::to_value(v).expect("json")).collect()
}

fn radio(mode: &str) -> String {
    format!("{MODE_GROUP_KEY}-{mode}")
}

/// Text under the node keyed `key` (its own and its descendants' text runs).
fn text_within(h: &Harness<FakeSettingsHost>, key: &str) -> String {
    let Some(node) = h.by_key(key) else { return String::new() };
    let [x, y, w, hgt] = node.info.rect;
    h.elements()
        .into_iter()
        .filter(|e| {
            let [ex, ey, ew, eh] = e.rect;
            ex >= x && ey >= y && ex + ew <= x + w + 0.5 && ey + eh <= y + hgt + 0.5
        })
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

/// ts: a fresh install with a usable model is on Auto, and choosing Ask saves it
#[test]
fn a_fresh_install_with_a_usable_model_is_on_auto_and_choosing_ask_saves_it() {
    let mut h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Auto"));
    assert_eq!(radios_in(&h, MODE_GROUP_KEY), ["Auto", "Ask", "Never ask"]);
    assert!(has_text(&h, "A model approves routine actions and asks you about the rest."));
    assert!(h.click(&radio("ask")));
    h.settle();
    assert_eq!(saves(&h), [json!({ "approvalMode": "ask" })]);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
}

/// ts: with no usable model Auto is hidden and the mode reads Ask
#[test]
fn with_no_usable_model_auto_is_hidden_and_the_mode_reads_ask() {
    let mut host = host(json!({ "approvalMode": "auto" }));
    host.usable = Some(false);
    let h = mount_approvals(host);
    assert_eq!(radios_in(&h, MODE_GROUP_KEY), ["Ask", "Never ask"]);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
    assert!(has_text(&h, "Auto appears once a model is connected in Providers."));
}

/// ts: a failed save puts the mode back
#[test]
fn a_failed_save_puts_the_mode_back() {
    let mut host = host(json!({ "approvalMode": "ask" }));
    host.fail_settings_save = true;
    let mut h = mount_approvals(host);
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
    assert!(h.click(&radio("never")));
    h.settle();
    assert_eq!(checked_in(&h, MODE_GROUP_KEY).as_deref(), Some("Ask"));
    // #1141: inline SettingsSaveBanner with role="alert" + Retry/Dismiss, no duplicate error toast.
    assert!(h.state().errors().is_empty(), "save failures surface inline, not as duplicate toasts");
    assert!(h.by_key("settings-save-banner-approvals").is_some(), "inline save banner renders");
    assert!(has_text(&h, "Couldn't change approvals."));
    assert!(h.by_role("button", "Retry").is_some());
    assert!(h.by_role("button", "Dismiss").is_some());
}

/// ts: on Linux the modes and What changed name the computer, not a Mac
#[test]
fn on_linux_the_modes_and_what_changed_name_the_computer_not_a_mac() {
    let mut host = host(json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade" }));
    host.platform = Platform::Linux;
    let h = mount_approvals(host);
    assert!(text_within(&h, MODE_GROUP_KEY).contains("Runs commands on your computer"));
    assert!(h.by_role("note", "What changed").is_some());
    assert!(text_within(&h, NOTE_KEY).contains("one mode for this computer"));
    let mac = regex_free_word(&crate::texts(&h).join(" "), "Mac");
    assert!(!mac, "no text names a Mac");
}

/// `\bMac\b` without a regex dependency.
fn regex_free_word(haystack: &str, word: &str) -> bool {
    haystack.split(|c: char| !c.is_alphanumeric()).any(|w| w == word)
}

/// ts: an upgraded install sees What changed once; Got it hides it for good
#[test]
fn an_upgraded_install_sees_what_changed_once_got_it_hides_it_for_good() {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade" })));
    assert!(a11y_node(&h, NOTE_KEY).is_some());
    assert!(text_within(&h, NOTE_KEY).contains("You're on Ask, so Aiden asks as before"));
    assert!(h.click(GOT_IT_KEY));
    h.settle();
    assert_eq!(saves(&h), [json!({ "approvalChangesSeen": true })]);
    assert!(h.by_role("note", "What changed").is_none());

    let h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    assert!(h.by_role("note", "What changed").is_none());
}

/// ts: the Approval model data-sharing note stays visible outside the closed Advanced fold
#[test]
fn the_approval_model_data_sharing_note_stays_visible_outside_the_closed_advanced_fold() {
    let h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    let note = h
        .elements()
        .into_iter()
        .find(|e| {
            e.text.as_deref().is_some_and(|t| {
                t.contains("In Auto, each action it reviews is sent to the approval model, with typed text, passwords and card details left out.")
            })
        })
        .expect("the note");
    assert!(!note.path.contains(ADVANCED_GROUP_KEY), "{}", note.path);
}

/// ts: Chats can start other chats is on by default under Advanced, saves childChats, and is absent where the desktop can't run it
#[test]
fn chats_can_start_other_chats_is_on_by_default_under_advanced_saves_child_chats_and_is_absent_where_the_desktop_cant_run_it()
 {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask" })));
    assert!(h.click(ADVANCED_GROUP_KEY));
    h.settle();
    assert!(h.by_role("switch", "Chats can start other chats").is_some(), "switch present on macOS");
    let before = crate::states(&h, CHILD_CHATS_KEY);
    assert!(!before.iter().any(|s| s == "disabled"));
    assert!(before.iter().any(|s| s == "checked"));
    assert!(h.click(CHILD_CHATS_KEY));
    h.settle();
    assert_eq!(saves(&h), [json!({ "childChats": false })]);
    assert!(!crate::states(&h, CHILD_CHATS_KEY).iter().any(|s| s == "checked"));

    let mut linux_host = host(json!({ "approvalMode": "ask", "childChats": false }));
    linux_host.platform = Platform::Linux;
    let mut h_linux = mount_approvals(linux_host);
    assert!(h_linux.click(ADVANCED_GROUP_KEY));
    h_linux.settle();
    assert!(h_linux.by_role("switch", "Chats can start other chats").is_some());
    assert!(!crate::states(&h_linux, CHILD_CHATS_KEY).iter().any(|s| s == "checked"));

    let mut other_host = host(json!({ "approvalMode": "ask" }));
    other_host.platform = Platform::Other;
    let mut h_other = mount_approvals(other_host);
    assert!(h_other.click(ADVANCED_GROUP_KEY));
    h_other.settle();
    assert!(h_other.by_role("switch", "Chats can start other chats").is_none());
}

/// Rust-only: the `InfoHint`s of `approval-mode-settings.tsx`; opening one closes the other.
#[test]
fn the_hints_say_what_the_modes_and_the_advanced_switches_leave_out() {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask", "botRoutinesGoAhead": true })));
    for (topic, says) in [
        ("approval modes", "Every Bot and workspace follows this, unless a workspace has its own"),
        ("approval model", "it uses the chat's or Bot's own model so nothing goes elsewhere."),
        ("chats starting other chats", "Started chats can't do more than the chat that started them."),
        ("routines going ahead", "Once off, it can't be turned back on; use Never ask instead."),
    ] {
        assert!(!has_text(&h, says), "{topic} starts closed");
        let trigger = h.by_role("button", &format!("About {topic}")).unwrap_or_else(|| panic!("{topic}"));
        // By keyboard: the open hint lies over the buttons below it.
        h.focus(trigger.key());
        h.settle();
        assert!(has_text(&h, says), "{topic}");
        assert_eq!(h.all_by_role("tooltip").len(), 1);
    }
}

/// ts: the routines switch appears only for someone who had it on, and only turns off
#[test]
fn the_routines_switch_appears_only_for_someone_who_had_it_on_and_only_turns_off() {
    let h = mount_approvals(host(json!({ "approvalMode": "ask" })));
    assert!(h.by_role("radiogroup", "Approval mode").is_some());
    assert!(h.by_role("switch", "Let routines go ahead without asking").is_none());

    let mut h_on = mount_approvals(host(json!({ "approvalMode": "ask", "botRoutinesGoAhead": true })));
    assert!(h_on.by_role("switch", "Let routines go ahead without asking").is_some());
    assert!(h_on.click(LEGACY_ROUTINES_KEY));
    h_on.settle();
    assert_eq!(saves(&h_on), [json!({ "botRoutinesGoAhead": false })]);
    assert!(h_on.by_role("switch", "Let routines go ahead without asking").is_none());
}

fn mount_bots(f: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    use aiden_feature_settings::SettingsHost as _;
    Harness::mount(
        f,
        |s, _cx| {
            let look = s.settings_look();
            rune::col()
                .w_full()
                .fill(look.p.window_base)
                .padding(24.0)
                .child(aiden_feature_settings::bot_bubbles::page(s, &look))
        },
        (900.0, 600.0),
        false,
    )
}

/// rust-only: a case main had until v0.75.0, "Bot messaging is one switch under Advanced: on unless turned off, and it saves botMessaging"
#[test]
fn bot_messaging_is_one_switch_under_advanced_on_unless_turned_off_and_it_saves_bot_messaging() {
    // Moved in #1140 to Devices & Bots → Bots (`Messaging` FieldSet).
    let mut h = mount_bots(host(json!({ "approvalMode": "ask" })));
    assert!(h.by_role("switch", "Bot messaging").is_some());
    let before = crate::states(&h, BOT_MESSAGING_KEY);
    assert!(!before.iter().any(|s| s == "disabled"));
    assert!(before.iter().any(|s| s == "checked"));
    assert!(h.click(BOT_MESSAGING_KEY));
    h.settle();
    assert_eq!(saves(&h), [json!({ "botMessaging": false })]);
    assert!(!crate::states(&h, BOT_MESSAGING_KEY).iter().any(|s| s == "checked"));

    let h_off = mount_bots(host(json!({ "approvalMode": "ask", "botMessaging": false })));
    assert!(h_off.by_role("switch", "Bot messaging").is_some());
    assert!(!crate::states(&h_off, BOT_MESSAGING_KEY).iter().any(|s| s == "checked"));
}

/// rust-only: a case main had until v0.75.0, "a failed Bot messaging save puts the switch back"
#[test]
fn a_failed_bot_messaging_save_puts_the_switch_back() {
    let mut f = host(json!({ "approvalMode": "ask" }));
    f.fail_settings_save = true;
    let mut h = mount_bots(f);
    assert!(h.by_role("switch", "Bot messaging").is_some());
    assert!(!crate::states(&h, BOT_MESSAGING_KEY).iter().any(|s| s == "disabled"));
    assert!(h.click(BOT_MESSAGING_KEY));
    h.settle();
    let attempts: Vec<serde_json::Value> =
        h.state().settings_save_attempts.iter().map(|v| serde_json::to_value(v).expect("json")).collect();
    assert_eq!(attempts, [json!({ "botMessaging": false })]);
    let after = crate::states(&h, BOT_MESSAGING_KEY);
    assert!(!after.iter().any(|s| s == "disabled"));
    assert!(after.iter().any(|s| s == "checked"));
    assert!(h.by_key("settings-save-banner-bots").is_some(), "failed Bot messaging save shows inline banner");
}

/// Settings in a short window opened at `section` with all sections ported.
fn mount_short_shell(mut f: FakeSettingsHost, section: SettingsSection) -> Harness<FakeSettingsHost> {
    f.capabilities = aiden_settings_core::SettingsCapabilities::electron(true, true, true, true, true);
    let loc = settings_location(section, false, 1_000);
    f.ui.section = loc.section;
    f.ui.anchor = loc.anchor;
    let mut h = Harness::mount(f, |s, cx| aiden_feature_settings::view(s, cx), (1280.0, 520.0), false);
    h.settle();
    h
}

/// Whether the Bot messaging switch is inside the page's scrollport.
fn bot_messaging_in_view(h: &Harness<FakeSettingsHost>) -> bool {
    let [_, top, _, height] = h.by_key(CONTENT_KEY).expect("Settings content").info.rect;
    let (_, y) = h.by_key(BOT_MESSAGING_KEY).expect("Bot messaging switch").center();
    y > top && y < top + height
}

/// rust-only: a case main had until v0.75.0, "opening Settings at Bot messaging scrolls its switch into view"
#[test]
fn opening_settings_at_bot_messaging_scrolls_its_switch_into_view() {
    // On main (#1140), Bots is a tab on Devices & Bots and BotBubbles is its anchor.
    let mut h = mount_short_shell(host(json!({ "approvalMode": "ask" })), SettingsSection::Bots);
    assert!(h.by_role("switch", "Bot messaging").is_some());
    assert!(bot_messaging_in_view(&h));

    // Navigating between Approvals and Bots lands on Bots with Bot messaging visible.
    for now in [2_000, 3_000] {
        h.update(|s, tx| {
            s.now = now;
            open_section(s, SettingsSection::Approvals, tx);
        });
        h.settle();
        assert!(h.by_role("switch", "Bot messaging").is_none());
        h.update(|s, tx| open_section(s, SettingsSection::Bots, tx));
        h.settle();
        assert!(bot_messaging_in_view(&h), "jump at {now}");
    }
}

/// rust-only: a case main had until v0.75.0, "a jump to Bot messaging waits for the rules list above it to load before scrolling"
#[test]
fn a_jump_to_bot_messaging_waits_for_the_rules_list_above_it_to_load_before_scrolling() {
    // On main (#1140), Bot messaging lives directly on the Bots tab (above Related settings),
    // so opening Settings at Bots makes the switch immediately available without waiting on rules.
    let mut f = host(json!({ "approvalMode": "ask" }));
    f.approval_rules_rows = None;
    let mut h = mount_short_shell(f, SettingsSection::Bots);
    assert!(!crate::states(&h, BOT_MESSAGING_KEY).iter().any(|s| s == "disabled"));
    assert!(bot_messaging_in_view(&h));

    let row = |id: &str, group: ApprovalRuleRowGroup, title: &str| ApprovalRuleRow {
        row_ref: ApprovalRuleRowRef::Rule { id: id.to_owned() },
        group,
        title: title.to_owned(),
        kind: "Tool".to_owned(),
        scope: ApprovalRuleRowScope { kind: "mac".to_owned(), label: None },
        legacy: false,
        decisions: vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
        hand_off: None,
        created_at: None,
    };
    h.update(|s, _| {
        s.approval_rules_rows = Some(vec![
            row("rule-1", ApprovalRuleRowGroup::Allow, "Always allow · web_fetch"),
            row("rule-2", ApprovalRuleRowGroup::Block, "Blocked · send_email"),
        ]);
    });
    h.settle();
    assert!(bot_messaging_in_view(&h));
}

/// rust-only: opening Settings at Bots succeeds even when the Approvals rules list failed to load.
#[test]
fn a_jump_to_bot_messaging_goes_through_when_the_rules_list_fails_to_load() {
    let mut f = host(json!({ "approvalMode": "ask" }));
    f.approval_rules_rows = None;
    f.approval_rules_error = Some("Couldn’t read your rules.".to_owned());
    let h = mount_short_shell(f, SettingsSection::Bots);
    assert!(bot_messaging_in_view(&h));
}

/// Failed save banners clear when leaving a section so stale Retry patches never survive navigation (M3).
#[test]
fn failed_save_banner_clears_when_leaving_section() {
    let mut f = host(json!({ "approvalMode": "ask" }));
    f.fail_settings_save = true;
    let mut h = mount_short_shell(f, SettingsSection::Approvals);
    assert!(h.click(&radio("never")));
    h.settle();
    assert!(h.by_key("settings-save-banner-approvals").is_some(), "failed save shows inline banner");

    h.update(|s, tx| open_section(s, SettingsSection::Appearance, tx));
    h.settle();
    h.update(|s, tx| open_section(s, SettingsSection::Approvals, tx));
    h.settle();
    assert!(h.by_key("settings-save-banner-approvals").is_none(), "leaving cleared the stale save banner");
}

/// Opening the `botBubbles` anchor opens the Bots tab and glides the Bubbles group into view (m10).
#[test]
fn bot_bubbles_anchor_glides_bubbles_group_into_view() {
    let h = mount_short_shell(host(json!({ "approvalMode": "ask" })), SettingsSection::BotBubbles);
    let group = h.by_key(aiden_feature_settings::bot_bubbles::GROUP_KEY).expect("Bot bubbles group");
    let [_, top, _, height] = h.by_key(CONTENT_KEY).expect("Settings content").info.rect;
    let (_, y) = group.center();
    assert!(
        y >= top && y <= top + height,
        "Bot bubbles group should be scrolled into view: y={y}, content={top}..{}",
        top + height
    );
}

/// The Advanced fold is open (closed content stays mounted, so its rows say nothing).
fn advanced_open(h: &Harness<FakeSettingsHost>) -> bool {
    crate::states(h, ADVANCED_GROUP_KEY).iter().any(|s| s == "expanded")
}

/// The Advanced row as a screen reader names it: title and summary.
fn advanced_name(h: &Harness<FakeSettingsHost>) -> String {
    h.by_key(ADVANCED_GROUP_KEY).and_then(|n| n.name().map(str::to_owned)).unwrap_or_default()
}

/// ts: global Bot messaging is not repeated on the Approvals page
#[test]
fn global_bot_messaging_is_not_repeated_on_the_approvals_page() {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask" })));
    assert!(h.by_role("radiogroup", "Approval mode").is_some());
    assert!(h.click(ADVANCED_GROUP_KEY));
    assert!(advanced_open(&h));
    assert!(h.by_role("switch", "Bot messaging").is_none());
}

/// ts: Advanced starts collapsed with a dynamic summary that follows changed settings
#[test]
fn advanced_starts_collapsed_with_a_dynamic_summary_that_follows_changed_settings() {
    let mut h = mount_approvals(host(json!({ "approvalModeOrigin": "fresh" })));
    assert!(has_text(&h, "The chat's model · Chats can start other chats on"));
    assert!(!advanced_open(&h));

    assert!(h.click(ADVANCED_GROUP_KEY));
    assert!(advanced_open(&h));
    let about = h.by_role("button", "About approval model").expect("the hint");
    assert!(h.click(about.key()));
    h.settle();
    assert!(has_text(&h, "By default it uses the chat's or Bot's own model"));
    h.press("Escape");
    h.settle();
    assert!(h.click(CHILD_CHATS_KEY));
    assert!(has_text(&h, "The chat's model · Chats can start other chats off"));
}

/// ts: the collapsed Advanced summary shows loading or unavailable instead of asserting defaults
#[test]
fn the_collapsed_advanced_summary_shows_loading_or_unavailable_instead_of_asserting_defaults() {
    let mut unread = FakeSettingsHost::new(SettingsSection::Approvals);
    unread.settings = None;
    let h = mount_approvals(unread);
    assert!(advanced_name(&h).contains("Loading…"));
    assert!(!has_text(&h, "Chats can start other chats on"));

    let mut unreadable = FakeSettingsHost::new(SettingsSection::Approvals);
    unreadable.settings = None;
    unreadable.limits_settings_error = true;
    let h = mount_approvals(unreadable);
    assert!(advanced_name(&h).contains("Settings unavailable"));
    assert!(!has_text(&h, "Chats can start other chats on"));
}

/// ts: Advanced opens automatically for the legacy routines switch
#[test]
fn advanced_opens_automatically_for_the_legacy_routines_switch() {
    let mut h = mount_approvals(host(json!({ "approvalMode": "ask", "botRoutinesGoAhead": true })));
    assert!(has_text(&h, "The chat's model · Chats can start other chats on · Routines go ahead on"));
    assert!(advanced_open(&h));
    // Turning the switch off takes its row away, not the fold the person is in.
    assert!(h.click(LEGACY_ROUTINES_KEY));
    assert!(h.by_key(LEGACY_ROUTINES_KEY).is_none());
    assert!(advanced_open(&h));
}

/// A workspace's own Approvals over its stored record.
struct WorkspaceApprovals {
    workspace: aiden_json::Value,
    settings: aiden_json::Value,
    patches: Vec<serde_json::Value>,
}

impl aiden_kernel::AppEnv for WorkspaceApprovals {
    fn now_ms(&self) -> i64 {
        1_000
    }
    fn platform(&self) -> Platform {
        Platform::MacOs
    }
}

impl WorkspaceApprovalHost for WorkspaceApprovals {
    fn workspace_value(&self) -> aiden_json::Value {
        self.workspace.clone()
    }
    fn global_settings_value(&self) -> Option<aiden_json::Value> {
        Some(self.settings.clone())
    }
    fn usable_model(&self) -> bool {
        true
    }
    fn patch_workspace(&mut self, patch: aiden_json::Value) {
        self.patches.push(serde_json::to_value(patch).expect("json"));
    }
}

fn mount_workspace(workspace: serde_json::Value, settings: serde_json::Value) -> Harness<WorkspaceApprovals> {
    fn view(s: &WorkspaceApprovals, _cx: &mut Cx<WorkspaceApprovals>) -> El {
        let look = Look::fallback(false);
        col().w_full().fill(look.p.window_base).child(workspace_approval_fields(s, &look))
    }
    let host = WorkspaceApprovals { workspace: workspace.into(), settings: settings.into(), patches: Vec::new() };
    Harness::mount(host, view, (700.0, 900.0), false)
}

/// ts: a workspace follows the global mode until customized, with all mode descriptions shown inline
#[test]
fn a_workspace_follows_the_global_mode_until_customized_with_all_mode_descriptions_shown_inline() {
    let mut h = mount_workspace(json!({}), json!({ "approvalMode": "never" }));
    assert!(h.by_role("radiogroup", "Approvals in this workspace").is_some());
    assert_eq!(checked_in(&h, WORKSPACE_APPROVALS_KEY).as_deref(), Some("Use Settings (Never ask)"));
    assert_eq!(radios_in(&h, WORKSPACE_APPROVALS_KEY), ["Use Settings (Never ask)", "Auto", "Ask", "Never ask"]);
    assert!(has_text(
        &h,
        "Follows Settings → Approvals & Automation → Approvals. Runs commands on your Mac, changes files"
    ));
    assert!(has_text(&h, "A model approves routine actions and asks you about the rest."));
    assert!(has_text(&h, "Asks before sending, spending or changing anything."));

    assert!(h.click(&format!("{WORKSPACE_APPROVALS_KEY}-ask")));
    assert_eq!(h.state().patches, [json!({ "approvalMode": "ask" })]);
}

/// ts: a workspace's Use Settings radio writes approvalMode: null
#[test]
fn a_workspace_s_use_settings_radio_writes_approval_mode_null() {
    let mut h = mount_workspace(json!({ "approvalMode": "ask" }), json!({ "approvalMode": "never" }));
    assert_eq!(checked_in(&h, WORKSPACE_APPROVALS_KEY).as_deref(), Some("Ask"));
    assert!(h.click(&format!("{WORKSPACE_APPROVALS_KEY}-global")));
    assert_eq!(h.state().patches, [json!({ "approvalMode": null })]);
}

/// ts: arrow keys on a workspace approval radio change the mode once
#[test]
fn arrow_keys_on_a_workspace_approval_radio_change_the_mode_once() {
    let mut h = mount_workspace(json!({}), json!({ "approvalMode": "ask" }));
    assert_eq!(checked_in(&h, WORKSPACE_APPROVALS_KEY).as_deref(), Some("Use Settings (Ask)"));
    h.focus(&format!("{WORKSPACE_APPROVALS_KEY}-global"));
    h.press("Down");
    assert_eq!(h.state().patches, [json!({ "approvalMode": "auto" })]);
}

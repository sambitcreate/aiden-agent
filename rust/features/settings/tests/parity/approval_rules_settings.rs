//! port-of: renderer/components/settings/approval-rules-settings.test.tsx

use aiden_approvals::approval_mode::MacGrantClass;
use aiden_approvals::approval_rules::{
    ApprovalRuleAddInput, ApprovalRuleDecision, ApprovalRuleRowRef, ApprovalRuleTarget,
};
use aiden_approvals::rules_page::{
    ApprovalRulePickerOption, ApprovalRuleRow, ApprovalRuleRowGroup, ApprovalRuleRowScope,
};
use aiden_core::Platform;
use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::approval_rules::{
    ADD_DIALOG_KEY, approval_rule_row_key, overlays, section, typed_rule_options,
};
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_rune_test::{Harness, Node};
use aiden_settings_core::SettingsSection;
use aiden_shared::tool_approval_scope::{
    ScopedApprovalToolName, ToolApprovalScope, describe_tool_approval_rule, rememberable_approval_scopes,
};
use rune::{Cx, El, col};
use serde_json::json;

use crate::{has_text, states, text_under};

fn sample_rows() -> Vec<ApprovalRuleRow> {
    vec![
        ApprovalRuleRow {
            row_ref: ApprovalRuleRowRef::Rule { id: "r1".into() },
            group: ApprovalRuleRowGroup::Allow,
            title: "Gmail".into(),
            kind: "Connected app".into(),
            scope: ApprovalRuleRowScope { kind: "mac".into(), label: None },
            legacy: false,
            decisions: vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
            hand_off: None,
            created_at: Some("2026-11-01T00:00:00.000Z".into()),
        },
        ApprovalRuleRow {
            row_ref: ApprovalRuleRowRef::BotAllow { bot_id: "bot:ada".into(), entry_id: "e1".into() },
            group: ApprovalRuleRowGroup::Allow,
            title: "calendar.example".into(),
            kind: "Site".into(),
            scope: ApprovalRuleRowScope { kind: "bot".into(), label: Some("Ada".into()) },
            legacy: true,
            decisions: vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
            hand_off: None,
            created_at: None,
        },
        ApprovalRuleRow {
            row_ref: ApprovalRuleRowRef::BotRule { bot_id: "bot:ada".into(), rule_id: "custom.1".into() },
            group: ApprovalRuleRowGroup::Ask,
            title: "Book a flight".into(),
            kind: "When a Bot wants to".into(),
            scope: ApprovalRuleRowScope { kind: "bot".into(), label: Some("Ada".into()) },
            legacy: true,
            decisions: vec![ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
            hand_off: Some(true),
            created_at: None,
        },
        ApprovalRuleRow {
            row_ref: ApprovalRuleRowRef::Rule { id: "r2".into() },
            group: ApprovalRuleRowGroup::Block,
            title: "bank.example".into(),
            kind: "Site".into(),
            scope: ApprovalRuleRowScope { kind: "mac".into(), label: None },
            legacy: false,
            decisions: vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
            hand_off: None,
            created_at: None,
        },
        ApprovalRuleRow {
            row_ref: ApprovalRuleRowRef::WorkspaceMac { workspace_id: "w1".into(), grant: MacGrantClass::Shell },
            group: ApprovalRuleRowGroup::Mac,
            title: "Run commands".into(),
            kind: "Mac".into(),
            scope: ApprovalRuleRowScope { kind: "workspace".into(), label: Some("Aiden".into()) },
            legacy: false,
            decisions: Vec::new(),
            hand_off: None,
            created_at: None,
        },
    ]
}

fn mount_rules(host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        let mut root = col().w_full().h_full().fill(look.p.window_base).padding(24.0).child(section(s, &look));
        root = root.children(overlays(s, &look, (900.0, 2400.0)));
        root
    }
    Harness::mount(host, view, (900.0, 2400.0), false)
}

fn base_host() -> FakeSettingsHost {
    let value = aiden_json::Value::from(json!({ "approvalMode": "ask" }));
    let mut host = FakeSettingsHost::new(SettingsSection::Approvals).with_settings(&value);
    host.platform = Platform::MacOs;
    host.approval_rules_computer_use = Some(true);
    host.approval_rules_rows = Some(sample_rows());
    host
}

fn group_key(title: &str) -> &'static str {
    match title {
        "Always allow" => "approval-rules-group-allow",
        "Always ask" => "approval-rules-group-ask",
        "Blocked" => "approval-rules-group-block",
        "Allowed on this Mac" | "Allowed on this computer" => "approval-rules-group-mac",
        _ => panic!("unknown group {title}"),
    }
}

fn nodes_under(h: &Harness<FakeSettingsHost>, ancestor: &Node, role: &str) -> Vec<Node> {
    let prefix = format!("{}/", ancestor.info.path);
    h.all_by_role(role)
        .into_iter()
        .filter(|n| n.info.path == ancestor.info.path || n.info.path.starts_with(&prefix))
        .collect()
}

fn click_radio_in(h: &mut Harness<FakeSettingsHost>, group_label: &str, radio_label: &str) {
    let group = h.by_role("radiogroup", group_label).expect("radiogroup");
    let radios = nodes_under(h, &group, "radio");
    let target = radios.into_iter().find(|r| r.name() == Some(radio_label)).expect("radio");
    assert!(h.click(target.key()));
    h.settle();
}

/// ts: rows land in their group with who they answer for, and the Mac's grants read and remove only
#[test]
fn rows_land_in_their_group_with_who_they_answer_for_and_the_mac_s_grants_read_and_remove_only() {
    let h = mount_rules(base_host());
    let allow = h.by_key(group_key("Always allow")).expect("Always allow");
    assert!(text_under(&h, &allow).contains("Gmail"));
    assert!(text_under(&h, &allow).contains("Added Nov 1, 2026"));
    assert!(text_under(&h, &allow).contains("Site · Only for Ada"));

    let ask = h.by_key(group_key("Always ask")).expect("Always ask");
    assert!(text_under(&h, &ask).contains("When a Bot wants to · Only for Ada · You do it yourself"));

    let block = h.by_key(group_key("Blocked")).expect("Blocked");
    assert!(text_under(&h, &block).contains("bank.example"));

    let mac = h.by_key(group_key("Allowed on this Mac")).expect("Allowed on this Mac");
    assert!(text_under(&h, &mac).contains("Allowed on this Mac"));
    assert_eq!(nodes_under(&h, &mac, "radiogroup").len(), 0, "a Mac grant has no decision to change");
    let remove = h.by_role("button", "Remove: Run commands").expect("Remove: Run commands");
    assert!(remove.info.path.starts_with(&format!("{}/", mac.info.path)));
}

/// ts: workspace Ask and Block rows say they also answer in its worktrees, while Allow stays scoped to the workspace
#[test]
fn workspace_ask_and_block_rows_say_they_also_answer_in_its_worktrees_while_allow_stays_scoped_to_the_workspace() {
    let mut host = base_host();
    let row = |id: &str, group| ApprovalRuleRow {
        row_ref: ApprovalRuleRowRef::Rule { id: id.into() },
        group,
        title: id.into(),
        kind: "Tool".into(),
        scope: ApprovalRuleRowScope { kind: "workspace".into(), label: Some("Aiden".into()) },
        legacy: false,
        decisions: vec![ApprovalRuleDecision::Allow, ApprovalRuleDecision::Ask, ApprovalRuleDecision::Block],
        hand_off: None,
        created_at: None,
    };
    host.approval_rules_rows = Some(vec![
        row("run_command", ApprovalRuleRowGroup::Allow),
        row("read_file", ApprovalRuleRowGroup::Ask),
        row("write_file", ApprovalRuleRowGroup::Block),
    ]);
    let h = mount_rules(host);
    for (group, scope) in [
        ("Always allow", "Tool · Only in Aiden"),
        ("Always ask", "Tool · In Aiden and its worktrees"),
        ("Blocked", "Tool · In Aiden and its worktrees"),
    ] {
        let node = h.by_key(group_key(group)).expect(group);
        assert!(text_under(&h, &node).contains(scope), "{group}: {}", text_under(&h, &node));
    }
}

/// ts: on Linux the grants are allowed on this computer, and their hint leaves out Computer Use
#[test]
fn on_linux_the_grants_are_allowed_on_this_computer_and_their_hint_leaves_out_computer_use() {
    let mut host = base_host();
    host.platform = Platform::Linux;
    host.approval_rules_computer_use = Some(false);
    let mut h = mount_rules(host);

    let grants = h.by_key(group_key("Allowed on this computer")).expect("Allowed on this computer");
    assert!(text_under(&h, &grants).contains("Allowed on this computer"));
    assert!(h.by_role("heading", "Allowed on this Mac").is_none());
    assert!(h.by_role("button", "Remove: Run commands").is_some());

    let hint_btn = h.by_role("button", "About what you allowed").expect("hint trigger");
    assert!(h.click(hint_btn.key()));
    h.settle();
    let tip = h.all_by_role("tooltip").into_iter().next().expect("tooltip");
    let tip_text = text_under(&h, &tip);
    assert!(tip_text.starts_with("Commands and file changes you allowed"), "got: {tip_text}");
}

/// ts: the segmented control and Remove report the row they belong to
#[test]
fn the_segmented_control_and_remove_report_the_row_they_belong_to() {
    let mut h = mount_rules(base_host());
    click_radio_in(&mut h, "Decision for Gmail", "Block");
    let remove_cal = h.by_role("button", "Remove: calendar.example").expect("Remove calendar");
    assert!(h.click(remove_cal.key()));
    h.settle();
    let add_block = h.by_role("button", "Add a rule to Blocked").expect("Add a rule to Blocked");
    assert!(h.click(add_block.key()));
    h.settle();
    assert_eq!(h.state().approval_rules_calls, vec!["decide Gmail block", "remove calendar.example", "add block"]);
    // Close the add dialog so we inspect the row's segmented control cleanly.
    let cancel = h.by_role("button", "Cancel").expect("Cancel");
    assert!(h.click(cancel.key()));
    h.settle();

    let words = h.by_role("radiogroup", "Decision for Book a flight").expect("Decision for Book a flight");
    let labels: Vec<String> =
        nodes_under(&h, &words, "radio").into_iter().map(|n| n.name().unwrap_or_default().to_owned()).collect();
    assert_eq!(labels, vec!["Ask", "Block"]);
}

/// rust-only: a case main had until v0.75.0, "in Never ask only Block rules apply: the page says so and the other rows read as dimmed"
#[test]
fn in_never_ask_only_block_rules_apply_the_page_says_so_and_the_other_rows_read_as_dimmed() {
    let mut host = base_host();
    host.set_stored(aiden_json::Value::from(json!({ "approvalMode": "never" })).as_object().unwrap().clone());
    let mut h = mount_rules(host);
    assert!(crate::has_text(&h, "In Never ask, only Block rules apply"));

    // #1134: in Never ask, Blocked stays open while Always allow / Always ask fold as inert disclosures.
    assert!(h.by_role("group", "bank.example").is_some(), "Blocked stays open in Never ask");
    assert!(h.click(group_key("Always allow")));
    assert!(h.click(group_key("Always ask")));
    h.settle();

    let opacity_of = |title: &str| -> f32 {
        let node = h.by_role("group", title).unwrap_or_else(|| panic!("missing group {title}"));
        h.elements().into_iter().find(|e| e.path == node.info.path).map(|e| e.opacity).unwrap_or(1.0)
    };
    assert!(opacity_of("Gmail") < 0.9, "Gmail should be dimmed");
    assert!(
        (opacity_of("Book a flight") - 1.0).abs() < 0.01,
        "Do it myself still hands the step to the person in Never ask"
    );
    assert!((opacity_of("bank.example") - 1.0).abs() < 0.01);
    assert!((opacity_of("Run commands") - 1.0).abs() < 0.01);
}

/// ts: a save in flight disables every row's controls and names the busy row
#[test]
fn a_save_in_flight_disables_every_row_s_controls_and_names_the_busy_row() {
    let rows = sample_rows();
    let mut host = base_host();
    host.approval_rules_pending = Some(approval_rule_row_key(&rows[1].row_ref));
    let h = mount_rules(host);

    let remove = h.by_role("button", "Remove: calendar.example").expect("Remove calendar");
    assert!(states(&h, remove.key()).iter().any(|s| s == "disabled"));
    assert!(crate::has_text(&h, "Removing…"));
    let radios = h.all_by_role("radio");
    assert!(!radios.is_empty());
    for r in radios {
        assert!(states(&h, r.key()).iter().any(|s| s == "disabled"), "radio {} not disabled", r.key());
    }
}

/// ts: loading and a failed read offer no rule actions; Try again reads again
#[test]
fn loading_and_a_failed_read_offer_no_rule_actions_try_again_reads_again() {
    let mut host = base_host();
    host.approval_rules_rows = None;
    let h = mount_rules(host);
    assert!(!h.all_by_role("status").is_empty());
    assert!(
        h.all_by_role("button")
            .into_iter()
            .filter(|b| b.name().is_some_and(|n| n.contains("Remove") || n.contains("Add a rule")))
            .count()
            == 0
    );

    let mut host_err = base_host();
    host_err.approval_rules_rows = None;
    host_err.approval_rules_error = Some("Aiden couldn’t read your rules.".into());
    let mut h_err = mount_rules(host_err);
    assert!(!h_err.all_by_role("alert").is_empty());
    let retry = h_err.by_role("button", "Try again").expect("Try again");
    assert!(h_err.click(retry.key()));
    h_err.settle();
    assert_eq!(h_err.state().approval_rules_calls, vec!["retry"]);
}

/// rust-only: a case main had until v0.75.0, "the trust links open their pages, and the locked note is always there"
#[test]
fn the_trust_links_open_their_pages_and_the_locked_note_is_always_there() {
    let mut host = base_host();
    host.capabilities.bots = Some(true);
    host.approval_rules_rows = Some(Vec::new());
    let mut h = mount_rules(host);

    // #1134/#1140: Also decides what runs folds behind a disclosure and includes Bot messaging (M8).
    // Each link leaves the page, so the fold is closed again for the next one
    // (settings-view.tsx mounts one section at a time).
    for name in ["Open Hooks", "Open Paired devices", "Open Bot messaging"] {
        assert!(!is_open(&h, "approval-rules-trust-links"));
        assert!(h.click("approval-rules-trust-links"));
        h.settle();
        let link = h.by_role("button", name).expect(name);
        assert!(h.click(link.key()));
        h.settle();
    }
    assert_eq!(h.state().approval_rules_calls, vec!["open hooks", "open remoteAccess", "open bots"]);
    assert!(crate::has_text(
        &h,
        "Passwords and two-factor codes always come to you, in every mode. Purchases and money do too, except in Never ask"
    ));

    // When zero rules exist, Rules sits behind a closed fold with an Add rule header action.
    assert!(h.click("approval-rules-empty-fold"));
    h.settle();
    let allow = h.by_key(&format!("{}-empty", group_key("Always allow"))).expect("Always allow");
    assert!(text_under(&h, &allow).contains("Choose Always on a card"));
}

/// ts: Add rule header action is a sibling button outside the disclosure trigger and never nested inside another button
#[test]
fn add_rule_header_action_is_a_sibling_button_outside_the_disclosure_trigger() {
    for (never, fold, title, add, decision) in [
        (false, "approval-rules-empty-fold", "Rules", "Add rule", ApprovalRuleDecision::Ask),
        (true, group_key("Always allow"), "Always allow", "Add a rule to Always allow", ApprovalRuleDecision::Allow),
    ] {
        let mut host = base_host();
        if never {
            let never = aiden_json::Value::from(json!({ "approvalMode": "never" }));
            host.set_stored(never.as_object().unwrap().clone());
        } else {
            host.approval_rules_rows = Some(Vec::new());
        }
        let mut h = mount_rules(host);
        let trigger = h.by_key(fold).expect("the fold's button");
        let name = trigger.name().expect("named").to_owned();
        assert!(name.starts_with(title), "{name}");
        assert!(!name.contains(add), "the action is no part of the fold's name: {name}");
        assert!(!nodes_under(&h, &trigger, "button").iter().any(|node| node.name() == Some(add)));

        let button = h.by_role("button", add).expect(add);
        h.click_node(&button);
        h.settle();
        assert_eq!(h.state().ui.approval_rules.adding, Some(decision), "the button adds a rule");
        assert!(!states(&h, fold).iter().any(|state| state == "expanded"), "and leaves the fold closed");
    }
}

/// ts: what the person types becomes a site or a sentence a Bot is held to
#[test]
fn what_the_person_types_becomes_a_site_or_a_sentence_a_bot_is_held_to() {
    let site: Vec<ApprovalRuleTarget> =
        typed_rule_options("https://www.Example.com/path").into_iter().map(|o| o.target).collect();
    assert_eq!(site, vec![ApprovalRuleTarget::Site { host: "example.com".into() }]);

    let words: Vec<ApprovalRuleTarget> = typed_rule_options("book a flight").into_iter().map(|o| o.target).collect();
    assert_eq!(words, vec![ApprovalRuleTarget::Text { text: "book a flight".into() }]);

    assert!(typed_rule_options("  ").is_empty());
}

/// ts: Add rule: pick a tool, choose Block, and the rule is added for the whole Mac
#[test]
fn add_rule_pick_a_tool_choose_block_and_the_rule_is_added_for_the_whole_mac() {
    let mut host = base_host();
    host.approval_rules_picker_options = Some(vec![
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Tool { tool: "browser_click".into() },
            label: "Click on web pages".into(),
            group: "Aiden".into(),
            description: None,
        },
        ApprovalRulePickerOption {
            target: ApprovalRuleTarget::Connector { server_id: "gmail".into() },
            label: "Gmail".into(),
            group: "Connected apps".into(),
            description: None,
        },
    ]);
    host.ui.approval_rules.open_add(ApprovalRuleDecision::Allow);
    let mut h = mount_rules(host);

    let confirm_key = format!("{ADD_DIALOG_KEY}-confirm");
    assert!(states(&h, &confirm_key).iter().any(|s| s == "disabled"), "nothing is chosen yet");

    let gmail = h.by_role("option", "Gmail").expect("Gmail option");
    assert!(h.click(gmail.key()));
    h.settle();

    click_radio_in(&mut h, "Decision", "Block");
    assert!(h.click(&confirm_key));
    h.settle();

    assert_eq!(h.state().approval_rules_added.len(), 1);
    assert_eq!(
        h.state().approval_rules_added[0],
        ApprovalRuleAddInput {
            target: ApprovalRuleTarget::Connector { server_id: "gmail".into() },
            decision: ApprovalRuleDecision::Block,
            owner: None,
            hand_off: false,
            label: Some("Gmail".into()),
        }
    );
    assert!(h.state().ui.approval_rules.adding.is_none());
}

/// ts: Add rule: sharing an image offers only Ask and Block, so an Allow chosen first becomes Ask
#[test]
fn add_rule_sharing_an_image_offers_only_ask_and_block_so_an_allow_chosen_first_becomes_ask() {
    let mut host = base_host();
    host.approval_rules_picker_options = Some(vec![ApprovalRulePickerOption {
        target: ApprovalRuleTarget::Tool { tool: "share_image".into() },
        label: "Share an image in chat".into(),
        group: "Aiden".into(),
        description: None,
    }]);
    host.ui.approval_rules.open_add(ApprovalRuleDecision::Allow);
    let mut h = mount_rules(host);

    let share = h.by_role("option", "Share an image in chat").expect("share_image option");
    assert!(h.click(share.key()));
    h.settle();

    let decision = h.by_role("radiogroup", "Decision").expect("Decision");
    let labels: Vec<String> =
        nodes_under(&h, &decision, "radio").into_iter().map(|n| n.name().unwrap_or_default().to_owned()).collect();
    assert_eq!(labels, vec!["Ask", "Block"]);

    let confirm_key = format!("{ADD_DIALOG_KEY}-confirm");
    assert!(h.click(&confirm_key));
    h.settle();
    assert_eq!(h.state().approval_rules_added.len(), 1);
    assert_eq!(h.state().approval_rules_added[0].decision, ApprovalRuleDecision::Ask);
}

/// ts: approval cards offer broader scopes only when the approval can be allowed
#[test]
fn approval_cards_offer_broader_scopes_only_when_the_approval_can_be_allowed() {
    let vals =
        |items: &[&str]| -> Vec<aiden_json::Value> { items.iter().map(|s| aiden_json::Value::from(*s)).collect() };
    assert_eq!(
        rememberable_approval_scopes(Some(&vals(&["always", "once", "chat"])), true),
        vec![ToolApprovalScope::Chat, ToolApprovalScope::Always]
    );
    assert_eq!(
        rememberable_approval_scopes(Some(&vals(&["once", "always", "bogus"])), true),
        vec![ToolApprovalScope::Always]
    );
    assert_eq!(
        rememberable_approval_scopes(Some(&vals(&["once", "chat", "always"])), false),
        Vec::<ToolApprovalScope>::new()
    );
    assert_eq!(rememberable_approval_scopes(None, true), Vec::<ToolApprovalScope>::new());
    assert_eq!(rememberable_approval_scopes(Some(&vals(&["once"])), true), Vec::<ToolApprovalScope>::new());
    assert_eq!(
        [ToolApprovalScope::Once, ToolApprovalScope::Chat, ToolApprovalScope::Always].map(ToolApprovalScope::label),
        ["Allow once", "Allow in this chat", "Allow in this workspace"]
    );
    assert_eq!(
        describe_tool_approval_rule(ScopedApprovalToolName::WriteFile, "out/report.txt"),
        "Create or replace out/report.txt"
    );
}

/// ts: a rules file that can't be read hides every rule, says what that means, and offers Try again or Start over
#[test]
fn a_rules_file_that_can_t_be_read_hides_every_rule_says_what_that_means_and_offers_try_again_or_start_over() {
    let mut host = base_host();
    host.approval_rules_unreadable = true;
    host.approval_rules_rows = Some(vec![sample_rows().remove(4)]);
    let mut h = mount_rules(host);

    let alert = h.all_by_role("alert").into_iter().next().expect("alert");
    assert!(text_under(&h, &alert).contains("every action asks first and Bots don’t act"));
    assert!(h.by_role("heading", "Always allow").is_none());
    assert!(h.by_role("heading", "Blocked").is_none());
    assert_eq!(
        h.all_by_role("button").into_iter().filter(|b| b.name().is_some_and(|n| n.contains("Add a rule"))).count(),
        0,
        "nothing can be added over a file that can't be read"
    );
    let retry = h.by_role("button", "Try again").expect("Try again");
    assert!(h.click(retry.key()));
    h.settle();
    let start_over = h.by_role("button", "Start over").expect("Start over");
    assert!(h.click(start_over.key()));
    h.settle();
    assert_eq!(h.state().approval_rules_calls, vec!["refresh", "set aside"]);
}

/// ts: Block on a Bot's site allowance asks first, because it blocks the whole site
#[test]
fn block_on_a_bot_s_site_allowance_asks_first_because_it_blocks_the_whole_site() {
    let mut h = mount_rules(base_host());
    click_radio_in(&mut h, "Decision for calendar.example", "Block");
    assert!(h.state().approval_rules_calls.is_empty(), "nothing changes before the person confirms");

    let dialog = h.all_by_role("alertdialog").into_iter().next().expect("alertdialog");
    assert!(text_under(&h, &dialog).contains("Ada will be blocked from every action on this site and its subdomains"));
    let cancel = h.by_role("button", "Cancel").expect("Cancel");
    assert!(h.click(cancel.key()));
    h.settle();
    assert!(h.all_by_role("alertdialog").is_empty());
    assert!(h.state().approval_rules_calls.is_empty());

    click_radio_in(&mut h, "Decision for calendar.example", "Block");
    assert!(!h.all_by_role("alertdialog").is_empty());
    let confirm = h.by_role("button", "Block site").expect("Block site");
    assert!(h.click(confirm.key()));
    h.settle();
    assert_eq!(h.state().approval_rules_calls, vec!["decide calendar.example block"]);

    // Ask needs no warning: it narrows nothing.
    click_radio_in(&mut h, "Decision for calendar.example", "Ask");
    assert_eq!(h.state().approval_rules_calls, vec!["decide calendar.example block", "decide calendar.example ask"]);
}

/// The fold keyed `key` is open (closed content stays mounted, so its rows say nothing).
fn is_open(h: &Harness<FakeSettingsHost>, key: &str) -> bool {
    states(h, key).iter().any(|s| s == "expanded")
}

/// The rule's row is dimmed.
fn dimmed(h: &Harness<FakeSettingsHost>, title: &str) -> bool {
    let row = h.by_role("group", title).unwrap_or_else(|| panic!("no row {title}"));
    h.elements().into_iter().find(|e| e.path == row.info.path).is_some_and(|e| e.opacity < 0.9)
}

/// ts: in Never ask only Block rules apply: Blocked stays expanded while inert groups fold and dim their rows
#[test]
fn in_never_ask_only_block_rules_apply_blocked_stays_expanded_while_inert_groups_fold_and_dim_their_rows() {
    let mut host = base_host();
    let never = aiden_json::Value::from(json!({ "approvalMode": "never" }));
    host = host.with_settings(&never);
    let mut h = mount_rules(host);
    assert!(has_text(&h, "In Never ask, only Block rules apply."));
    assert!(has_text(&h, "bank.example"));
    assert!(!is_open(&h, group_key("Always allow")));
    assert!(!is_open(&h, group_key("Always ask")));
    assert!(has_text(&h, "2 rules · Not applied in Never ask"));
    assert!(has_text(&h, "1 rule · Not applied in Never ask"));
    assert!(h.click(group_key("Always allow")));
    assert!(h.click(group_key("Always ask")));
    h.settle();
    assert!(dimmed(&h, "Gmail"));
    assert!(!dimmed(&h, "Book a flight"), "Do it myself still hands the step to the person in Never ask");
    assert!(!dimmed(&h, "bank.example"));
    assert!(!dimmed(&h, "Run commands"));
}

/// ts: in Never ask an empty Blocked group stays visible while populated inert groups fold
#[test]
fn in_never_ask_an_empty_blocked_group_stays_visible_while_populated_inert_groups_fold() {
    let never = aiden_json::Value::from(json!({ "approvalMode": "never" }));
    let mut host = base_host().with_settings(&never);
    host.approval_rules_rows = Some(sample_rows().into_iter().take(1).collect());
    let mut h = mount_rules(host);
    assert!(has_text(&h, "Add a rule to stop something in every mode"));
    assert!(has_text(&h, "1 rule · Not applied in Never ask"));
    assert!(!is_open(&h, group_key("Always allow")));
    assert!(h.click(group_key("Always allow")));
    h.settle();
    assert!(is_open(&h, group_key("Always allow")));
    assert!(has_text(&h, "Gmail"));
    let add = h.by_role("button", "Add a rule to Blocked").expect("Blocked's Add rule");
    assert!(h.click(add.key()));
    assert_eq!(h.state().approval_rules_calls, ["add block"]);
}

/// ts: with zero standing rules, Rules and Also decides what runs start collapsed while the locked note stays visible
#[test]
fn with_zero_standing_rules_rules_and_also_decides_what_runs_start_collapsed_while_the_locked_note_stays_visible() {
    let mut host = base_host();
    host.capabilities.bots = Some(true);
    host.approval_rules_rows = Some(Vec::new());
    let mut h = mount_rules(host);
    assert!(has_text(&h, "No standing rules yet · Add allow, ask, or block rules"));
    assert!(!is_open(&h, "approval-rules-empty-fold"));
    assert!(has_text(&h, "Hooks, Approved folders, Paired devices, and Bot messaging"));
    assert!(!is_open(&h, "approval-rules-trust-links"));
    assert!(has_text(&h, "Passwords and two-factor codes always come to you, in every mode."));

    // Add rule in the fold's header opens the add dialog without opening the fold.
    let add = h.by_role("button", "Add rule").expect("the header's Add rule");
    assert!(h.click(add.key()));
    h.settle();
    assert_eq!(h.state().approval_rules_calls, ["add ask"]);
    assert!(h.state().ui.approval_rules.adding.is_some());
    h.update(|s, _| s.ui.approval_rules.close_add());
    h.settle();
    assert!(!is_open(&h, "approval-rules-empty-fold"));

    for link in ["Open Hooks", "Open Bot messaging", "Open Paired devices"] {
        assert!(h.click("approval-rules-trust-links"));
        h.settle();
        let open = h.by_role("button", link).expect(link);
        assert!(h.click(open.key()));
        h.settle();
    }
    assert_eq!(h.state().approval_rules_calls, ["add ask", "open hooks", "open bots", "open remoteAccess"]);
}

/// ts: when some rule groups are populated, populated groups stay expanded and empty groups fold behind a compact disclosure
#[test]
fn when_some_rule_groups_are_populated_populated_groups_stay_expanded_and_empty_groups_fold_behind_a_compact_disclosure()
 {
    let mut host = base_host();
    host.approval_rules_rows = Some(sample_rows().into_iter().take(1).collect());
    let mut h = mount_rules(host);
    assert!(has_text(&h, "Gmail"));
    assert!(h.by_key(group_key("Always ask")).is_none());
    assert!(h.by_key(group_key("Blocked")).is_none());
    assert!(has_text(&h, "Always ask, Blocked · No rules yet"));
    assert!(!is_open(&h, "approval-rules-other-groups-fold"));
    assert!(h.click("approval-rules-other-groups-fold"));
    h.settle();
    let add = h.by_role("button", "Add a rule to Blocked").expect("Blocked's Add rule");
    assert!(h.click(add.key()));
    assert_eq!(h.state().approval_rules_calls, ["add block"]);
}

/// ts: the Bot messaging trust link is hidden where Bots are unavailable
#[test]
fn the_bot_messaging_trust_link_is_hidden_where_bots_are_unavailable() {
    let mut host = base_host();
    host.capabilities.bots = Some(false);
    let mut h = mount_rules(host);
    assert!(has_text(&h, "Hooks, Approved folders, and Paired devices"));
    assert!(h.click("approval-rules-trust-links"));
    h.settle();
    assert!(h.by_role("button", "Open Hooks").is_some());
    assert!(h.by_role("button", "Open Bot messaging").is_none());
}

/// ts: adding the first rule from the header defaults to Ask and returns focus to the new group's Add rule trigger
#[test]
fn adding_the_first_rule_from_the_header_defaults_to_ask_and_returns_focus_to_the_new_group_s_add_rule_trigger() {
    let mut host = base_host();
    host.approval_rules_rows = Some(Vec::new());
    host.approval_rules_picker_options = Some(vec![ApprovalRulePickerOption {
        target: ApprovalRuleTarget::Tool { tool: "browser_click".into() },
        label: "Click on web pages".into(),
        group: "Aiden".into(),
        description: None,
    }]);
    // The new rule comes back with the next read of the list, in its group.
    host.approval_rules_added_row = Some(ApprovalRuleRow {
        group: ApprovalRuleRowGroup::Ask,
        title: "Click on web pages".into(),
        kind: "Tool".into(),
        ..sample_rows().remove(0)
    });
    let mut h = mount_rules(host);
    let trigger = h.by_role("button", "Add rule").expect("the header's Add rule");
    h.focus(trigger.key());
    h.press("Enter");
    h.settle();
    let option = h.by_role("option", "Click on web pages").expect("the tool");
    assert!(h.click(option.key()));
    h.settle();
    let decision = h.by_role("radiogroup", "Decision").expect("the decision");
    let on: Vec<_> = nodes_under(&h, &decision, "radio")
        .into_iter()
        .filter(|r| states(&h, r.key()).iter().any(|s| s == "checked"))
        .filter_map(|r| r.name().map(str::to_owned))
        .collect();
    assert_eq!(on, ["Ask"]);
    assert!(h.click(&format!("{ADD_DIALOG_KEY}-confirm")));
    h.settle();
    assert!(h.by_role("dialog", "Add rule").is_none());
    assert_eq!(h.state().approval_rules_added[0].decision, ApprovalRuleDecision::Ask);
    let group_trigger = h.by_role("button", "Add a rule to Always ask").expect("the new group's Add rule");
    assert_eq!(h.focused().as_deref(), Some(group_trigger.key()));
}

//! From `renderer/components/bots/{handoff-card,settings-change-cards}.test.tsx`.
//!
//! What the chat's cards say about a Linux computer more than one Bot uses, through the chat pane
//! the app draws.
//!
//! port-of: renderer/components/bots/settings-change-cards.test.tsx

use std::rc::Rc;

use aiden_bot_computers::shared::{
    BOT_COMPUTER_SHARED_ID, BotComputerController, BotComputerKind, BotComputerRunState, BotComputerSetupState,
    BotComputerStatus, BotComputerVmStatus, BotComputersRequirements, BotComputersSettings, BotComputersStatus,
};
use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::chat_pane::{
    BotChatEffect, BotChatPaneAction, BotChatPaneEdits, BotChatPaneState, BotLiveSnapshot, BotPaneText,
    bot_chat_pane_view,
};
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::remote_bot_session::RemoteBotHandoff;
use aiden_feature_bots_pages::shared_computers::BotPaneComputers;
use aiden_feature_bots_pages::turns::BotTranscriptEntry;
use aiden_rune_test::Harness;
use rune::{Cx, El, TextEdit};
use serde_json::{Value, json};

use super::{all_text, click_role, has_role_name, kit, mount_with, states};

struct Host {
    pane: BotChatPaneState,
    edits: BotChatPaneEdits,
    effects: Vec<BotChatEffect>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t, _) = kit();
    let act: ActionCallback<Host, BotChatPaneAction> = Rc::new(|s: &mut Host, action| {
        let effects = s.pane.dispatch(action, &mut s.edits);
        s.effects.extend(effects);
    });
    let typed = Rc::new(|_: &mut Host, _: BotPaneText| {});
    bot_chat_pane_view(&s.pane, &s.edits, |s: &mut Host| &mut s.edits, act, typed, &p, &t)
}

fn mount(name: &str, snapshot: BotLiveSnapshot, computers: BotPaneComputers) -> Harness<Host> {
    let mut pane = BotChatPaneState {
        bot_id: "bot-1".to_owned(),
        bot_name: name.to_owned(),
        snapshot: Some(snapshot),
        now_ms: 1_000_000,
        computers,
        ..Default::default()
    };
    pane.on_mount(1_000_000);
    pane.resolve_needs_you();
    let edits = BotChatPaneEdits { composer: TextEdit::new(String::new()), ..BotChatPaneEdits::default() };
    mount_with(Host { pane, edits, effects: Vec::new() }, view)
}

fn vm(id: &str, name: &str, bots: &[&str]) -> BotComputerVmStatus {
    BotComputerVmStatus {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: if id == BOT_COMPUTER_SHARED_ID { BotComputerKind::Shared } else { BotComputerKind::Dedicated },
        vm_name: format!("aiden-vm-{id}"),
        state: BotComputerRunState::Stopped,
        base_build: "20261123-2671".to_owned(),
        outdated: false,
        assigned_bot_ids: bots.iter().map(|bot| (*bot).to_owned()).collect(),
        active_bot_id: None,
        queued_bot_ids: Vec::new(),
        disk_used_bytes: None,
        last_used_at: None,
        controller: BotComputerController::Bot,
        activity: None,
    }
}

/// The computers there are, with bot-1 on the one that lists it, and the names of `named` Bots.
fn computers(vms: Vec<BotComputerVmStatus>, named: &[(&str, &str)]) -> BotPaneComputers {
    let mine = vms.iter().filter(|vm| vm.assigned_bot_ids.iter().any(|id| id == "bot-1"));
    let computers = mine
        .map(|vm| BotComputerStatus {
            bot_id: "bot-1".to_owned(),
            vm_name: vm.vm_name.clone(),
            computer_id: vm.id.clone(),
            computer_name: vm.name.clone(),
            shared: vm.kind == BotComputerKind::Shared,
            state: vm.state,
            base_build: vm.base_build.clone(),
            outdated: false,
            last_used_at: None,
            controller: BotComputerController::Bot,
            activity: None,
            active_bot_id: None,
            queue_position: None,
        })
        .collect();
    BotPaneComputers {
        status: Some(BotComputersStatus {
            setup: BotComputerSetupState::Ready {
                base_version: "13".to_owned(),
                base_build: "20261123-2671".to_owned(),
                update_available: false,
                element_control: Some(true),
            },
            settings: BotComputersSettings::default(),
            disk_used_bytes: 0,
            free_disk_bytes: None,
            vms,
            computers,
            requirements: BotComputersRequirements {
                download_bytes: 3_221_225_472,
                base_disk_bytes: 8_000_000_000,
                setup_free_bytes: 24_696_061_952,
                memory_per_computer_bytes: 4 << 30,
                base_version: "13".to_owned(),
                max_running_limit: 4,
            },
            migration_notice: None,
        }),
        settled: true,
        asked: true,
        bot_names: named.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect(),
    }
}

fn on_computer(kind: &str) -> BotLiveSnapshot {
    let mut snapshot = BotLiveSnapshot::empty("bot-1");
    snapshot.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    let sign_in = kind == "sign_in";
    snapshot.handoff = Some(RemoteBotHandoff {
        wait_id: "wait-1".to_owned(),
        kind: kind.to_owned(),
        action: if sign_in { "Sign in to github.com" } else { "Approve the update" }.to_owned(),
        why: None,
        open_url: sign_in.then(|| "https://github.com".to_owned()),
        origin: sign_in.then(|| "https://github.com".to_owned()),
        target: Some("computer".to_owned()),
        takes_note: false,
        on_mac: false,
    });
    snapshot
}

/// main: a computer sign-in card on a shared VM warns that other Bots share the desktop and Chromium sign-ins
#[test]
fn a_computer_sign_in_card_on_a_shared_vm_warns_that_other_bots_share_the_desktop_and_chromium_sign_ins() {
    let shared =
        |bots: &[&str]| computers(vec![vm("shared", "Shared computer", bots)], &[("bot-2", "Ben"), ("bot-3", "Clara")]);
    let text = all_text(&mount("Ada", on_computer("sign_in"), shared(&["bot-1", "bot-2", "bot-3"])));
    for line in [
        "Opens on Shared computer, with you in control. Ada waits until you answer, and never sees your password.",
        "Shared computer: Ben, Clara also use Shared computer and share its Linux desktop and Chromium sign-ins.",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }

    let text = all_text(&mount("Ada", on_computer("action"), shared(&["bot-1", "bot-2"])));
    for line in [
        "Opens on Shared computer, with you in control. Ada waits until you answer.",
        "Shared computer: Ben also uses Shared computer and shares its Linux desktop and Chromium sign-ins.",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }

    let text = all_text(&mount("Ada", on_computer("action"), shared(&["bot-1"])));
    let line = "Shared computer: other Bots assigned to Shared computer share its Linux desktop and Chromium sign-ins.";
    assert!(text.contains(line), "another Bot can join at any time: {text}");
}

/// rust-only: a computer no other Bot uses is the Bot's own, and one another Bot joined is not
#[test]
fn a_hand_off_on_a_computer_no_other_bot_uses_calls_it_the_bots_own() {
    let own = computers(vec![vm("vm-a", "Ada's computer", &["bot-1"])], &[]);
    let text = all_text(&mount("Ada", on_computer("action"), own));
    assert!(text.contains("Opens on Ada’s own computer, with you in control. Ada waits until you answer."), "{text}");
    assert!(!text.contains("Shared computer"), "{text}");

    let joined = computers(vec![vm("vm-a", "Ada's computer", &["bot-1", "bot-2"])], &[("bot-2", "Ben")]);
    let text = all_text(&mount("Ada", on_computer("action"), joined));
    assert!(text.contains("Shared computer: Ben also uses Ada's computer and shares its"), "{text}");
}

fn held(change: Value) -> BotLiveSnapshot {
    let mut snapshot = BotLiveSnapshot::empty("bot-1");
    snapshot.entries.push(BotTranscriptEntry::SettingsChange {
        id: "entry-1".to_owned(),
        change,
        status: "pending".to_owned(),
        at: None,
    });
    snapshot
}

fn apply_disabled(h: &Harness<Host>) -> bool {
    states(h, "button", "Apply").iter().any(|state| state == "disabled")
}

/// ts: a held computer change asks Change computer? and explains the Linux computer request
#[test]
fn a_held_computer_change_asks_change_computer_and_explains_the_linux_computer_request() {
    let change = json!({
        "changeId": "c-computer", "mode": "held", "fields": ["computer"], "heldReason": "widens",
        "lines": ["Computer: New dedicated computer (Research Linux)"],
    });
    // A new computer needs nothing looked up, so it can be approved before the computers are read.
    let mut h = mount("Chief", held(change), BotPaneComputers::default());
    assert!(has_role_name(&h, "group", "Change computer?"));
    let text = all_text(&h);
    assert!(text.contains("Chief asked to change its Linux computer."), "{text}");
    assert!(text.contains("Computer: New dedicated computer (Research Linux)"), "{text}");
    assert!(!apply_disabled(&h));
    assert!(click_role(&mut h, "button", "Apply"));
    h.settle();
    assert!(
        h.state()
            .effects
            .iter()
            .any(|effect| matches!(effect, BotChatEffect::AnswerCard { decision, .. } if decision == "apply")),
        "{:?}",
        h.state().effects
    );
}

/// ts: a held computer change resolves raw computer IDs to VM names, names existing Bots, and discloses shared sessions
#[test]
fn a_held_computer_change_resolves_raw_computer_ids_to_vm_names_names_existing_bots_and_discloses_shared_sessions() {
    let change = json!({
        "changeId": "c-computer-existing", "mode": "held", "fields": ["computer"], "heldReason": "widens",
        "lines": ["Computer: vm-lab"],
    });
    let known = computers(vec![vm("vm-lab", "Lab Linux", &["bot-ben"])], &[("bot-ben", "Ben")]);
    let text = all_text(&mount("Chief", held(change), known));
    assert!(text.contains("Computer: Lab Linux (already used by Ben)"), "{text}");
    let warning = "Bots on Lab Linux share one Linux desktop, user (aiden-bot), and Chromium sign-ins.";
    assert!(text.contains(warning), "{text}");
}

/// ts: a held computer change matches strictly by VM id (never spoofed display name) and disables Apply until computers load
#[test]
fn a_held_computer_change_matches_strictly_by_vm_id_and_disables_apply_until_computers_load() {
    let change = json!({
        "changeId": "c-computer-spoof", "mode": "held", "fields": ["name", "computer"], "heldReason": "widens",
        "lines": ["Name: Chief → Planner", "Computer: vm-X"],
        "computer": { "kind": "existing", "computerId": "vm-X" },
    });
    let mut h = mount("Chief", held(change), BotPaneComputers::default());
    let text = all_text(&h);
    assert!(apply_disabled(&h), "nobody can approve a computer they can't see yet");
    assert!(text.contains("Name: Chief → Planner"), "{text}");
    assert!(text.contains("Loading computer details…"), "{text}");
    assert!(!text.contains("vm-X"), "{text}");

    let vms = || vec![vm("vm-decoy", "vm-X", &[]), vm("vm-X", "Ben's Private Lab", &["bot-ben"])];
    h.update(|s, _| s.pane.computers = computers(vms(), &[("bot-ben", "Ben")]));
    h.settle();
    let text = all_text(&h);
    assert!(!apply_disabled(&h));
    let line = "Name: Chief → Planner · Computer: Ben's Private Lab (already used by Ben)";
    assert!(text.contains(line), "{text}");
    let warning = "Bots on Ben's Private Lab share one Linux desktop, user (aiden-bot), and Chromium sign-ins.";
    assert!(text.contains(warning), "{text}");

    h.update(|s, _| s.pane.computers = computers(vms(), &[]));
    h.settle();
    let text = all_text(&h);
    assert!(text.contains("Computer: Ben's Private Lab (already used by another Bot)"), "{text}");
    assert!(!text.contains("bot-ben"), "{text}");
}

/// rust-only: a computer change that also reaches out more says both, and one that only reaches out says that
#[test]
fn a_held_change_says_whether_it_is_about_the_computer_reaching_out_or_both() {
    let reason = |fields: &[&str], lines: &[&str]| {
        let change = json!({
            "changeId": "c", "mode": "held", "fields": fields, "heldReason": "widens", "lines": lines,
        });
        all_text(&mount("Chief", held(change), BotPaneComputers { settled: true, ..BotPaneComputers::default() }))
    };
    let both = reason(&["computer", "schedules"], &["Computer: Shared computer", "Schedules: Off → On"]);
    assert!(both.contains("Chief asked to change its Linux computer and reach out to you more on its own."), "{both}");
    assert!(both.contains("Bots on Shared computer share one Linux desktop"), "{both}");
    let schedules = reason(&["schedules"], &["Schedules: Off → On"]);
    assert!(schedules.contains("Enable schedules?"), "{schedules}");
    assert!(schedules.contains("Chief asked to reach out to you more on its own."), "{schedules}");
}

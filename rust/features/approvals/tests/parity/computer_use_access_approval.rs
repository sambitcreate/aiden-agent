//! port-of: renderer/components/computer-use-access-approval.test.tsx

use aiden_computer_use::platform::{ComputerUsePermissions, ComputerUseState, ComputerUseStatus};
use aiden_feature_approvals::fake::{self, FakeApprovalsHost};
use aiden_feature_approvals::{
    ApprovalsState, CARD_KEY, ComputerUseHostKind, ComputerUseReadinessState, PendingApproval,
    computer_use_continue_callout,
};
use aiden_rune_test::Harness;
use aiden_shared::tool_approval_scope::ToolApprovalScope;
use rune::{Cx, El, col};
use serde_json::json;

use crate::{button_names, card_named, subtree_texts};

fn a11y_states<S>(h: &Harness<S>, key: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_disabled<S>(h: &Harness<S>, key: &str) -> bool {
    a11y_states(h, key).iter().any(|s| s == "disabled")
}

fn ready_status() -> ComputerUseStatus {
    ComputerUseStatus {
        enabled: true,
        beta: true,
        state: ComputerUseState::Ready,
        detail: "Computer Use is ready.".to_owned(),
        ready: true,
        available: true,
        retryable: false,
        can_request_permissions: false,
        driver_version: None,
        permissions: ComputerUsePermissions { accessibility: Some(true), screen_recording: Some(true) },
    }
}

fn missing_screen_recording() -> ComputerUseStatus {
    ComputerUseStatus {
        state: ComputerUseState::PermissionRequired,
        detail: "Allow Screen Recording for Aiden in System Settings.".to_owned(),
        ready: false,
        can_request_permissions: true,
        permissions: ComputerUsePermissions { accessibility: Some(true), screen_recording: Some(false) },
        ..ready_status()
    }
}

fn access_request() -> PendingApproval {
    let mut p = PendingApproval::new("cu-1", "computer_use", "Use your computer in this chat");
    p.details = Some(json!({ "kind": "computer-use-access" }).into());
    p.scopes = vec![ToolApprovalScope::Chat, ToolApprovalScope::Always];
    p
}

fn mount_card(
    host_kind: ComputerUseHostKind,
    readiness: ComputerUseReadinessState,
    after_request: Option<ComputerUseReadinessState>,
    after_check_again: Option<ComputerUseReadinessState>,
) -> Harness<FakeApprovalsHost> {
    let mut state = ApprovalsState::default();
    state.present(access_request(), 1);
    let mut host = FakeApprovalsHost::new(state);
    host.computer_use_host = host_kind;
    host.computer_use_readiness = readiness;
    host.computer_use_after_request = after_request;
    host.computer_use_after_check_again = after_check_again;
    if host_kind == ComputerUseHostKind::Local {
        host.computer_use_status_checks.push(true);
    }
    let mut h = Harness::mount(host, fake::view, (520.0, 640.0), false);
    h.settle();
    h
}

fn choose_always_allow(h: &mut Harness<FakeApprovalsHost>) {
    h.click("approval-more");
    let item = h.by_role("menuitem", "Always allow").expect("Always allow menuitem");
    assert!(
        item.info.description.as_deref().is_some_and(|d| d.contains("every chat"))
            || subtree_texts(h, "approval-remember-always").iter().any(|t| t.contains("every chat")),
        "Always allow item must explain every chat"
    );
    h.click("approval-remember-always");
}

struct CalloutHost {
    approvals: FakeApprovalsHost,
    continue_disabled_reason: Option<String>,
    events: Vec<&'static str>,
}

impl CalloutHost {
    fn new(readiness: ComputerUseReadinessState, continue_disabled_reason: Option<&str>) -> Self {
        let mut approvals = FakeApprovalsHost::new(ApprovalsState::default());
        approvals.computer_use_readiness = readiness;
        Self { approvals, continue_disabled_reason: continue_disabled_reason.map(str::to_owned), events: Vec::new() }
    }
}

impl aiden_kernel::AppEnv for CalloutHost {
    fn now_ms(&self) -> i64 {
        self.approvals.now_ms()
    }
    fn platform(&self) -> aiden_core::Platform {
        self.approvals.platform()
    }
    fn reduced_motion(&self) -> bool {
        self.approvals.reduced_motion()
    }
}
impl aiden_kernel::AppFeedback for CalloutHost {}
impl aiden_kernel::AppOverlays for CalloutHost {}

impl aiden_feature_approvals::ApprovalsHost for CalloutHost {
    fn approvals(&self) -> &ApprovalsState {
        self.approvals.approvals()
    }
    fn approvals_mut(&mut self) -> &mut ApprovalsState {
        self.approvals.approvals_mut()
    }
    fn send_decision(&mut self, reply: &aiden_feature_approvals::ApprovalReply) {
        self.approvals.send_decision(reply);
    }
    fn shortcut_target(&self, focused: Option<&str>) -> aiden_composer_core::keys::ShortcutTarget {
        self.approvals.shortcut_target(focused)
    }
    fn message_drafts(&self) -> Vec<String> {
        self.approvals.message_drafts()
    }
    fn computer_use_readiness(&self) -> ComputerUseReadinessState {
        self.approvals.computer_use_readiness()
    }
    fn computer_use_request_permissions(&mut self) {
        self.approvals.computer_use_request_permissions();
    }
    fn computer_use_check_again(&mut self) {
        self.approvals.computer_use_check_again();
    }
}

fn callout_view(host: &CalloutHost, cx: &mut Cx<CalloutHost>) -> El {
    let p =
        aiden_ui::Pal::fallback(if cx.system_dark() { aiden_theme::Scheme::Dark } else { aiden_theme::Scheme::Light });
    let t = aiden_ui::Type::at(14.0, 12.0);
    col().w_full().h_full().padding(16.0).fill(p.window_base).child(computer_use_continue_callout(
        host,
        host.continue_disabled_reason.as_deref(),
        false,
        |h: &mut CalloutHost| h.events.push("continue"),
        |h: &mut CalloutHost| h.events.push("dismiss"),
        &p,
        &t,
    ))
}

/// ts: the access request offers this chat or every chat, never a one-off allow
#[test]
fn the_access_request_offers_this_chat_or_every_chat_never_a_one_off_allow() {
    let h = mount_card(ComputerUseHostKind::Local, ComputerUseReadinessState::Loaded(ready_status()), None, None);
    assert!(card_named(&h, "Use your Mac with Computer Use?"));
    let allow = h.by_role("button", "Allow in this chat").expect("Allow in this chat button");
    assert!(!is_disabled(&h, allow.key()));
    assert_eq!(button_names(&h, CARD_KEY), vec!["Deny", "Allow in this chat", "More ways to allow"]);
    assert!(h.by_role("button", "Allow once").is_none());
    assert!(h.by_role("list", "macOS permissions").is_none());
}

/// ts: each choice answers with the scope it names
#[test]
fn each_choice_answers_with_the_scope_it_names() {
    let mut h = mount_card(ComputerUseHostKind::Local, ComputerUseReadinessState::Loaded(ready_status()), None, None);
    assert!(!is_disabled(&h, h.by_role("button", "Allow in this chat").unwrap().key()));

    h.click("approval-allow");
    h.update(|s, _| {
        s.state.reply.present("reset");
        s.state.reply.present("cu-1");
    });

    choose_always_allow(&mut h);
    h.update(|s, _| {
        s.state.reply.present("reset");
        s.state.reply.present("cu-1");
    });

    h.click("approval-deny");

    assert_eq!(h.state().decisions(), vec![("allow", Some("chat")), ("allow", Some("always")), ("deny", None)]);
}

/// ts: missing macOS permissions hold both allows until System Settings grants them
#[test]
fn missing_macos_permissions_hold_both_allows_until_system_settings_grants_them() {
    let mut h = mount_card(
        ComputerUseHostKind::Local,
        ComputerUseReadinessState::Loaded(missing_screen_recording()),
        Some(ComputerUseReadinessState::Loaded(ready_status())),
        None,
    );
    assert!(h.by_role("list", "macOS permissions").is_some());
    let rows: Vec<String> = h.elements().into_iter().filter(|e| e.role == "listitem").filter_map(|e| e.label).collect();
    assert_eq!(rows, vec!["AccessibilityAllowed", "Screen RecordingNot allowed"]);
    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t.contains("quit and reopen Aiden")));

    let allow_chat = h.by_role("button", "Allow in this chat").unwrap();
    let allow_more = h.by_role("button", "More ways to allow").unwrap();
    assert!(is_disabled(&h, allow_chat.key()));
    assert!(is_disabled(&h, allow_more.key()));
    assert!(
        allow_chat.info.description.as_deref().is_some_and(|d| d.contains("Accessibility and Screen Recording")),
        "allow button must explain missing permissions"
    );

    h.click("approval-deny");
    assert_eq!(h.state().decisions(), vec![("deny", None)]);
    h.update(|s, _| {
        s.state.reply.present("reset");
        s.state.reply.present("cu-1");
    });

    h.click("cu-open-system-settings");
    assert_eq!(h.state().computer_use_permission_requests, 1);
    assert!(!is_disabled(&h, h.by_role("button", "Allow in this chat").unwrap().key()));
    assert!(!is_disabled(&h, h.by_role("button", "More ways to allow").unwrap().key()));
    assert!(h.by_role("list", "macOS permissions").is_none());
}

/// ts: without a permission prompt to offer, the checklist explains what is wrong instead
#[test]
fn without_a_permission_prompt_to_offer_the_checklist_explains_what_is_wrong_instead() {
    let unavailable = ComputerUseStatus {
        state: ComputerUseState::Unavailable,
        detail: "The signed Computer Use helper is missing.".to_owned(),
        ready: false,
        can_request_permissions: false,
        permissions: ComputerUsePermissions { accessibility: None, screen_recording: None },
        ..ready_status()
    };
    let h = mount_card(ComputerUseHostKind::Local, ComputerUseReadinessState::Loaded(unavailable), None, None);
    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t == "The signed Computer Use helper is missing."));
    assert!(h.by_role("button", "Open System Settings").is_none());
    assert!(is_disabled(&h, h.by_role("button", "Allow in this chat").unwrap().key()));
}

/// ts: a failed readiness check stops checking until Check again forces a fresh probe
#[test]
fn a_failed_readiness_check_stops_checking_until_check_again_forces_a_fresh_probe() {
    let mut h = mount_card(
        ComputerUseHostKind::Local,
        ComputerUseReadinessState::Failed("The Computer Use helper did not respond.".to_owned()),
        None,
        Some(ComputerUseReadinessState::Loaded(ready_status())),
    );
    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t.contains("The Computer Use helper did not respond")));
    assert!(is_disabled(&h, h.by_role("button", "Allow in this chat").unwrap().key()));
    assert_eq!(h.state().computer_use_status_checks, vec![true]);

    h.click("cu-check-again");
    assert!(!is_disabled(&h, h.by_role("button", "Allow in this chat").unwrap().key()));
    assert_eq!(h.state().computer_use_status_checks, vec![true, true]);
    assert!(h.by_role("button", "Check again").is_none());
}

/// ts: a remote viewer leaves setup to the host Mac and never checks this Mac
#[test]
fn a_remote_viewer_leaves_setup_to_the_host_mac_and_never_checks_this_mac() {
    let mut h = mount_card(
        ComputerUseHostKind::Remote,
        ComputerUseReadinessState::Loaded(missing_screen_recording()),
        None,
        None,
    );
    assert!(subtree_texts(&h, CARD_KEY).iter().any(|t| t == "Finish any Computer Use setup on that Mac."));
    assert!(!is_disabled(&h, h.by_role("button", "Allow in this chat").unwrap().key()));
    choose_always_allow(&mut h);
    assert_eq!(h.state().decisions(), vec![("allow", Some("always"))]);
    assert!(h.by_role("list", "macOS permissions").is_none());
    assert!(h.state().computer_use_status_checks.is_empty());
}

/// ts: once ready, the callout continues or dismisses the stopped task
#[test]
fn once_ready_the_callout_continues_or_dismisses_the_stopped_task() {
    let mut h = Harness::mount(
        CalloutHost::new(ComputerUseReadinessState::Loaded(ready_status()), None),
        callout_view,
        (520.0, 360.0),
        false,
    );
    h.settle();
    assert!(subtree_texts(&h, "computer-use-continue-callout").iter().any(|t| t == "Continue where Aiden left off?"));
    h.click("cu-continue-action");
    assert_eq!(h.state().events, vec!["continue"]);
    h.click("cu-continue-dismiss");
    assert_eq!(h.state().events, vec!["continue", "dismiss"]);
}

/// ts: while permissions are still missing, the callout shows the checklist and only Dismiss
#[test]
fn while_permissions_are_still_missing_the_callout_shows_the_checklist_and_only_dismiss() {
    let mut h = Harness::mount(
        CalloutHost::new(ComputerUseReadinessState::Loaded(missing_screen_recording()), None),
        callout_view,
        (520.0, 420.0),
        false,
    );
    h.settle();
    assert!(h.by_role("list", "macOS permissions").is_some());
    assert!(h.by_role("button", "Continue").is_none());
    assert!(h.by_role("button", "Open System Settings").is_some());
    h.click("cu-continue-dismiss");
    assert_eq!(h.state().events, vec!["dismiss"]);
}

/// ts: a chat that cannot send keeps Continue disabled and says why
#[test]
fn a_chat_that_cannot_send_keeps_continue_disabled_and_says_why() {
    let mut h = Harness::mount(
        CalloutHost::new(ComputerUseReadinessState::Loaded(ready_status()), Some("Choose a model before sending.")),
        callout_view,
        (520.0, 360.0),
        false,
    );
    h.settle();
    assert!(subtree_texts(&h, "computer-use-continue-callout").iter().any(|t| t == "Choose a model before sending."));
    let cont = h.by_role("button", "Continue").expect("Continue button");
    assert!(is_disabled(&h, cont.key()));
    assert_eq!(cont.info.description.as_deref(), Some("Choose a model before sending."));
}

#[test]
fn snap_computer_use_and_form_fill_surfaces() {
    let env = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]);
    let Some(dir) = env.get("AIDEN_SNAP_DIR") else { return };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).expect("create snap dir");

    let make_cu_pending = || {
        let mut p = PendingApproval::new("cu-snap-1", "computer_use", "Use your computer in this chat");
        p.details = Some(aiden_json::json!({ "kind": "computer-use-access" }));
        p.scopes = vec![ToolApprovalScope::Chat, ToolApprovalScope::Always];
        p
    };

    for dark in [false, true] {
        let suffix = if dark { "dark" } else { "light" };

        let write_snap = |mut h: Harness<FakeApprovalsHost>, name: &str| {
            h.settle();
            if let Some(shot) = h.snap() {
                shot.write_png(&dir.join(format!("{name}-{suffix}.png"))).expect("write png");
            }
        };

        // 1. Computer Use access approval — Ready
        let mut host = FakeApprovalsHost::new(ApprovalsState {
            pending: Some(make_cu_pending()),
            pending_count: 1,
            ..Default::default()
        });
        host.computer_use_readiness = ComputerUseReadinessState::Loaded(ready_status());
        write_snap(Harness::mount(host, fake::view, (580.0, 360.0), dark), "approvals-cu-access-ready");

        // 2. Computer Use access approval — Missing macOS permissions
        let mut host = FakeApprovalsHost::new(ApprovalsState {
            pending: Some(make_cu_pending()),
            pending_count: 1,
            ..Default::default()
        });
        host.computer_use_readiness = ComputerUseReadinessState::Loaded(missing_screen_recording());
        write_snap(Harness::mount(host, fake::view, (580.0, 520.0), dark), "approvals-cu-access-missing-perms");

        // 3. Form Fill approval card
        let mut ff_pending = PendingApproval::new("ff-snap-1", "form_fill", "Fill 2 fields in Safari");
        ff_pending.details = Some(aiden_json::json!({
            "kind": "form-fill-batch",
            "planId": "plan_snap",
            "sourceDocument": "patient.txt",
            "sourceHashPrefix": "4f43b442e79b",
            "targetApp": "Safari",
            "targetTitle": "Registration",
            "rows": [
                {
                    "order": 0,
                    "elementIndex": 3,
                    "label": "First name",
                    "value": "Ada",
                    "sourceLabel": "First name",
                    "sourceLine": 1
                },
                {
                    "order": 1,
                    "elementIndex": 4,
                    "label": "Last name",
                    "value": "Lovelace",
                    "sourceLabel": "Last name",
                    "sourceLine": 2
                }
            ],
            "skippedRows": [
                { "label": "Submit", "reason": "Submit is never part of a fill batch." }
            ],
            "fillCount": 2,
            "reviewCount": 1,
            "submitExcluded": true
        }));
        let host = FakeApprovalsHost::new(ApprovalsState {
            pending: Some(ff_pending),
            pending_count: 1,
            ..Default::default()
        });
        write_snap(Harness::mount(host, fake::view, (600.0, 560.0), dark), "approvals-form-fill");

        // 4. Computer Use Continue callout — Ready + Missing permissions
        for (tag, status, height) in [
            ("approvals-cu-continue-ready", ready_status(), 220.0),
            ("approvals-cu-continue-missing-perms", missing_screen_recording(), 400.0),
        ] {
            let mut h_c = Harness::mount(
                CalloutHost::new(ComputerUseReadinessState::Loaded(status), None),
                callout_view,
                (560.0, height),
                dark,
            );
            h_c.settle();
            if let Some(shot) = h_c.snap() {
                shot.write_png(&dir.join(format!("{tag}-{suffix}.png"))).expect("write png");
            }
        }
    }
}

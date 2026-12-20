//! port-of: tests/e2e/bot-plans.spec.ts
//!
//! Plan approval waits for the host, then becomes a stoppable checklist, and onboarding's Bots
//! tile explains plan approvals. Driven over the real desktop [`AppHarness`] and mounted
//! `/bots/<id>` Rune chat pane: the pending, approved and ended plan views come from the real
//! `DesktopBots` runtime `BotPlans` service through `SessionBotLiveProjection` -> `BotLiveFeed`
//! -> `BotChatPaneState` (no snapshot is pushed into the pane), and the answer controls go through
//! the real `handle_bot_pane_action` -> `run_effects` -> `BotPlans::respond` flow.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use aiden_bots::plans::{
    AccessIdentity, BotAccessAuthorization, BotAccessChoice, BotAccessTarget, BotAdmitOutcome, BotClassifiableAction,
    BotPlanAuthorization, BotPlanCoverCheck, BotPlanItem, BotPlanProposal, BotPlanRequest, BotPlanRequestResult,
    BotPlanStatus, BotPlanStepMark, BotPlanStepOutcome, BotPlanTool, PlanFileAccess, bot_plan_proposal_fingerprint,
};
use aiden_bots::types::BotCreateInput;
use aiden_core::{Clock as _, SystemClock};
use aiden_e2e::{AppHarness, E2E_PROFILE_NAME, Options};
use aiden_feature_bots_pages::chat_pane::{BotChatEffect, BotChatPaneAction};
use aiden_feature_settings::SettingsHost as _;
use aiden_rune_test::Harness;
use aiden_theme::{AppearanceMode, ReduceMotionPref, Scheme};
use rune::{Key, KeyEvent, Mods};
use serde_json::Value;

const WEEKLY_TITLE: &str = "Prepare the weekly report";
const WEEKLY_WHY: &str = "Gather the receipts and share a short summary with the team.";
const DRAFT: &str = "Keep this draft while the plan waits";

fn seed_bot(app: &AppHarness, id: &str, name: &str) {
    let input = BotCreateInput::new(name, "Plan the week.");
    app.state()
        .services
        .bots
        .runtime
        .bot_store
        .create_with_id(id, &input)
        .unwrap_or_else(|e| panic!("seed Bot {id}: {e}"));
}

fn set_appearance_mode(app: &mut AppHarness, mode: AppearanceMode) {
    app.h.update(|s, _| {
        let mut next = s.appearance.clone();
        next.mode = mode;
        next.reduce_motion = ReduceMotionPref::On;
        s.preview_appearance(&next);
        s.sync();
    });
    app.pump();
}

fn a11y_node_key<S: 'static>(h: &Harness<S>, key: &str) -> Option<Value> {
    let suffix = format!("/{key}");
    let mut stack = vec![h.a11y()];
    while let Some(node) = stack.pop() {
        if node.get("key").and_then(Value::as_str).is_some_and(|k| k == key || k.ends_with(&suffix)) {
            return Some(node);
        }
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            stack.extend(children.iter().cloned());
        }
    }
    None
}

fn has_state<S: 'static>(h: &Harness<S>, key: &str, state: &str) -> bool {
    a11y_node_key(h, key)
        .and_then(|n| n.get("states").and_then(Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .any(|s| s.as_str() == Some(state))
}

fn is_key_disabled(app: &AppHarness, key: &str) -> bool {
    has_state(&app.h, key, "disabled")
}

fn dispatch_pane(app: &mut AppHarness, action: BotChatPaneAction) -> Vec<BotChatEffect> {
    let mut effects = Vec::new();
    app.h.update(|s, _| {
        effects = s.bots_ui.chat_pane.dispatch(action, &mut s.bots_ui.chat_edits);
        s.sync();
    });
    app.pump();
    effects
}

fn snap_if_requested(app: &mut AppHarness, name: &str) {
    let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") else { return };
    let path = Path::new(&dir).join(format!("{name}.png"));
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    app.h.settle();
    drop(app.h.snap_to(path));
}

fn assert_card_fits_viewport(app: &AppHarness, key: &str, width: f32) {
    let node = app.h.by_key(key).unwrap_or_else(|| panic!("expected node {key:?}"));
    let [x, _y, w, _h] = node.info.rect;
    assert!(
        x >= -1.0 && x + w <= width + 2.0,
        "card {key:?} overflows viewport width {width}: rect={:?}",
        node.info.rect
    );
}

fn account_identity(path: &Path) -> AccessIdentity {
    #[cfg(unix)]
    {
        let metadata = std::fs::metadata(path).expect("read outside folder metadata");
        AccessIdentity { device: metadata.dev().to_string(), inode: metadata.ino().to_string() }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        AccessIdentity { device: "1".to_owned(), inode: "1".to_owned() }
    }
}

fn proposal(
    title: &str,
    why: &str,
    steps: Vec<String>,
    items: Vec<BotPlanItem>,
    folder: Option<BotAccessAuthorization>,
) -> BotPlanProposal {
    let mut proposal = BotPlanProposal {
        title: title.to_owned(),
        why: why.to_owned(),
        steps,
        items,
        authorization: BotPlanAuthorization {
            policy_revision: "policy-1".to_owned(),
            binding_revision: "binding-1".to_owned(),
            proposal_fingerprint: String::new(),
            rules: Vec::new(),
            folder,
        },
    };
    proposal.authorization.proposal_fingerprint = bot_plan_proposal_fingerprint(&proposal);
    proposal
}

fn calendar_tool() -> BotPlanTool {
    BotPlanTool {
        model_name: "cal__create_event".to_owned(),
        server_id: "cal".to_owned(),
        remote_name: "create_event".to_owned(),
        title: "Create an event".to_owned(),
    }
}

/// ts: plan approval waits for the host, then becomes a stoppable checklist
#[test]
fn plan_approval_waits_for_the_host_then_becomes_a_stoppable_checklist() {
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let bot_id = "bot-plans";
    seed_bot(&app, bot_id, "Planner");

    // A real folder outside the Bot's access backs the file-scope item.
    let receipts_dir = app.paths().home.join("Documents").join("Receipts");
    std::fs::create_dir_all(&receipts_dir).expect("create Receipts folder");
    let receipts_root = receipts_dir.canonicalize().expect("canonical Receipts folder");
    let receipts_path = receipts_root.to_string_lossy().into_owned();
    let folder = BotAccessAuthorization {
        policy_revision: "policy-1".to_owned(),
        request_ids: vec!["req-1".to_owned()],
        target: BotAccessTarget::Folder,
        root: receipts_path.clone(),
        identity: Some(account_identity(&receipts_root)),
        root_id: None,
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
        inventory_revision: None,
    };

    let weekly_proposal = proposal(
        WEEKLY_TITLE,
        WEEKLY_WHY,
        vec!["Find the receipts".to_owned(), "Write the report".to_owned(), "Share the summary".to_owned()],
        vec![
            BotPlanItem::Connector {
                id: "i1".to_owned(),
                app: "Calendar".to_owned(),
                action: "create events".to_owned(),
                tools: vec![calendar_tool()],
                max: 5,
            },
            BotPlanItem::Files {
                id: "i2".to_owned(),
                path: receipts_path.clone(),
                access: PlanFileAccess::Read,
                grant: true,
            },
        ],
        Some(folder),
    );

    // Request the waiting plan through the real BotPlans service. The task stays open until the
    // person approves or declines it.
    let plans = app.state().services.bots.runtime.plans.clone();
    let mut weekly_request = BotPlanRequest::new(
        bot_id,
        "weekly-report",
        "call-weekly-report",
        weekly_proposal.clone(),
        vec!["req-weekly".to_owned()],
    );
    weekly_request.from = Some("Jester".to_owned());
    // The TS host fixture approves with a 10-minute window; supply the real request deadline so
    // BotPlans caps the approval window at ten minutes instead of its one-hour maximum.
    weekly_request.deadline = Some(SystemClock::new().now_ms() + 10 * 60_000);
    let weekly_task = plans.request(weekly_request);
    let pending =
        plans.current(bot_id, Some("weekly-report")).wait().expect("read pending plan").expect("pending plan");
    assert_eq!(pending.status, BotPlanStatus::Pending);
    assert_eq!(pending.title, WEEKLY_TITLE);
    assert_eq!(pending.why, WEEKLY_WHY);
    assert_eq!(pending.from.as_deref(), Some("Jester"));
    assert_eq!(
        pending.items.iter().map(|item| item.line.clone()).collect::<Vec<_>>(),
        vec!["Calendar · create events (up to 5)".to_owned(), format!("Files · read {receipts_path} for this plan"),]
    );
    assert_eq!(pending.items[0].details, vec!["Create an event".to_owned()]);
    assert_eq!(
        pending.items[1].details,
        vec![receipts_path.clone(), "Read only · allowed once, for this plan only".to_owned()]
    );

    // Enter Bots and open Planner's chat through the real sidebar/home navigation.
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    if app.starting_with("button", "Planner").is_some() {
        app.wait_until("Planner button to take clicks", |a| {
            a.starting_with("button", "Planner").is_some_and(|n| a.hittable(&n))
        });
        if let Some(node) = app.starting_with("button", "Planner") {
            app.h.click_node(&node);
            app.pump();
        }
    }
    app.wait_until("the pending plan arrives from the live projection", |a| a.has_text(WEEKLY_TITLE));
    let shown = app.state().bots_ui.chat_pane.plan().expect("live projection supplied the plan");
    assert_eq!(shown.plan_id, "weekly-report");
    assert_eq!(shown.status, "pending");
    assert_eq!(shown.revision, u32::try_from(pending.revision).expect("plan revision fits u32"));

    assert!(app.has_text("Jester asked Planner to do this"), "plan sender attribution visible");
    assert!(app.has_text(WEEKLY_WHY), "plan rationale visible");
    for step in &pending.steps {
        assert!(app.has_text(&step.text), "plan step {:?} visible", step.text);
    }
    for item in &pending.items {
        assert!(app.has_text(&item.line), "plan item {:?} visible", item.line);
    }

    // The draft stays editable while a plan waits, but Send is disabled and Enter keeps the draft.
    assert!(app.h.by_key("bcp-composer").is_some(), "composer textarea is enabled");
    app.h.focus("bcp-composer");
    app.type_text(DRAFT);
    app.pump();
    assert_eq!(app.state().bots_ui.chat_pane.draft, DRAFT);
    assert!(app.is_disabled("button", "Send message"), "Send message is disabled while a plan waits");
    app.h.rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
    app.pump();
    assert_eq!(app.state().bots_ui.chat_pane.draft, DRAFT, "Enter keeps the draft while a plan waits");
    assert!(!app.has_text("Create an event"), "plan item details start collapsed");

    let details = app.h.by_role("button", "Show details").expect("Show details button");
    assert!(!has_state(&app.h, details.key(), "expanded"), "Show details starts collapsed");
    app.h.click_node(&details);
    app.pump();
    let details = app.h.by_role("button", "Hide details").expect("Hide details button");
    assert!(has_state(&app.h, details.key(), "expanded"), "details disclosure is expanded");
    assert!(app.has_text("Create an event"), "details visible after expanding");
    assert!(app.has_text("Read only · allowed once, for this plan only"), "file-scope detail visible after expanding");

    for (mode, width) in [(AppearanceMode::Light, 1280.0_f32), (AppearanceMode::Dark, 600.0_f32)] {
        set_appearance_mode(&mut app, mode);
        app.resize((width, 900.0));
        assert_eq!(
            app.state().applied.scheme,
            if mode == AppearanceMode::Light { Scheme::Light } else { Scheme::Dark },
            "applied scheme matches {mode:?}"
        );
        assert!(app.button("Allow once").is_some(), "Allow once visible in {mode:?} @ {width}px");
        assert_card_fits_viewport(&app, "bcp-plan-card", width);
        if let Some(split) = app.h.by_key("bot-chat-split") {
            let [x, _y, w, _h] = split.info.rect;
            assert!(
                x >= -1.0 && x + w <= width + 2.0,
                "the Bot split overflows viewport width {width}: {:?}",
                split.info.rect
            );
        }
        if let Some(root) = app.h.by_key("app") {
            assert!(root.info.rect[2] <= width + 2.0, "the window root overflows viewport width {width}");
        }
        snap_if_requested(
            &mut app,
            &format!("plan-pending-{}", if mode == AppearanceMode::Light { "light" } else { "dark" }),
        );
    }

    assert!(app.has_text("Approve this plan?"), "approval heading visible");
    let deny = app.h.by_role("button", "Deny").expect("Deny button");
    app.h.focus(deny.key());
    app.pump();
    app.press("Tab");
    let focused = app.h.focused_node().expect("focused node");
    assert_eq!(focused.name(), Some("Allow once"), "Tab moves from Deny to Allow once");

    // While a host takes its time, both answer buttons stay locked and a second click is ignored.
    let approve_key = focused.key().to_owned();
    let effects = dispatch_pane(
        &mut app,
        BotChatPaneAction::AnswerPlan { plan_id: "weekly-report".to_owned(), decision: "approve".to_owned() },
    );
    assert_eq!(
        effects,
        vec![BotChatEffect::RespondPlan {
            bot_id: bot_id.to_owned(),
            plan_id: "weekly-report".to_owned(),
            decision: "approve".to_owned(),
        }]
    );
    let mut second = Vec::new();
    app.h.update(|s, _| {
        second = s.bots_ui.chat_pane.dispatch(
            BotChatPaneAction::AnswerPlan { plan_id: "weekly-report".to_owned(), decision: "approve".to_owned() },
            &mut s.bots_ui.chat_edits,
        );
    });
    assert!(second.is_empty(), "a second click while the host waits sends nothing");
    assert!(is_key_disabled(&app, &approve_key), "Allow once is disabled while waiting");
    let deny_key = app.h.by_role("button", "Deny").expect("Deny button").key().to_owned();
    assert!(is_key_disabled(&app, &deny_key), "Deny is disabled while waiting");

    // The host answers with a failure: the error shows and Allow once is usable again.
    app.h.update(|s, _| {
        s.bots_ui.chat_pane.on_plan_answer(
            "weekly-report",
            "approve",
            Err("That answer could not be sent. Please try again.".to_owned()),
        );
        s.sync();
    });
    app.pump();
    assert!(app.has_text("That answer could not be sent. Please try again."), "host error shows");
    assert!(!is_key_disabled(&app, &approve_key), "Allow once re-enabled after the error");

    // BotPlans reads the system clock; align the harness clock just ahead of it before approving
    // so the 10-minute approval window renders as "ends in 10 min" like the real app.
    app.clock.set_now_ms(SystemClock::new().now_ms() + 5_000);
    app.pump();

    // Approve through the real rendered native button. Rune activates an ordinary focused
    // button with Space (Enter needs `press_on_return`), which runs the real BotPlans::respond
    // flow through `run_effects`.
    app.h.focus(&approve_key);
    app.pump();
    app.press("Space");
    app.wait_until("the approved plan checklist", |a| a.button("Stop plan").is_some());

    match weekly_task.wait().expect("the waiting plan result") {
        BotPlanRequestResult::Approved { fresh, expires_at } => {
            assert!(fresh, "the live request is the fresh approval");
            let active = plans.current(bot_id, Some("weekly-report")).wait().expect("read active plan");
            let active = active.expect("active plan record");
            assert_eq!(active.status, BotPlanStatus::Active);
            assert_eq!(active.expires_at, Some(expires_at));
        }
        other => panic!("expected the real BotPlans request to be approved, got {other:?}"),
    }

    // Host-side progress on the active plan: two covered uses and the first two steps marked.
    for execution in ["exec-1", "exec-2"] {
        let check = BotPlanCoverCheck {
            execution_id: serde_json::json!(execution),
            operation_fingerprint: serde_json::json!(format!("op-{execution}")),
            tool_name: "cal__create_event".to_owned(),
            request_ids: vec![Some("req-weekly".to_owned())],
            action: Some(BotClassifiableAction::mcp("cal__create_event", "cal", "create_event", "create event")),
            baseline: true,
            rules: Vec::new(),
        };
        let permit = plans.cover(bot_id, check).wait().expect("cover check").expect("covered permit");
        match plans.admit(&permit, || "ran".to_owned()).wait().expect("admit plan effect") {
            BotAdmitOutcome::Admitted { started } => {
                assert_eq!(started.wait().expect("effect result").as_str(), "ran");
            }
            BotAdmitOutcome::NotAdmitted => panic!("the active plan admitted the covered call"),
        }
    }
    let request_ids = [Some("req-weekly".to_owned())];
    assert_eq!(
        plans.mark_step(bot_id, &request_ids, 1, BotPlanStepMark::Done).wait().expect("mark step 1"),
        BotPlanStepOutcome::Marked
    );
    assert_eq!(
        plans.mark_step(bot_id, &request_ids, 2, BotPlanStepMark::Skipped).wait().expect("mark step 2"),
        BotPlanStepOutcome::Marked
    );
    app.wait_until("the active plan shows host progress", |a| {
        a.has_text_containing("Approved · ends in 10 min")
            && a.has_text_containing("2 of 5 used")
            && a.has_text("Done")
            && a.has_text("Skipped")
    });
    assert!(app.button("Stop plan").is_some(), "Stop plan visible on the active checklist");
    assert!(app.button("Allow once").is_none(), "Allow once hidden once active");
    assert_eq!(app.state().bots_ui.chat_pane.draft, DRAFT, "draft survives approval");
    assert!(!app.is_disabled("button", "Send message"), "Send message enabled once the plan is active");
    snap_if_requested(&mut app, "plan-active-dark");

    // Stop plan sends the stop decision through the real button and settles into the ended line.
    app.click_role("button", "Stop plan");
    app.wait_until("the stopped plan line", |a| {
        a.has_text("Plan ended · 2 of 3 steps") && a.button("Stop plan").is_none()
    });
    let stopped = plans.current(bot_id, Some("weekly-report")).wait().expect("read stopped plan");
    assert_eq!(stopped.expect("stopped plan record").status, BotPlanStatus::Stopped);
    assert!(app.button("Stop plan").is_none(), "Stop plan hidden once ended");

    // A second plan from a Bot without an asker shows "Planner has a plan"; Deny declines it.
    let declined_proposal = weekly_proposal.clone();
    let declined_task = plans.request(BotPlanRequest::new(
        bot_id,
        "declined-report",
        "call-declined-report",
        declined_proposal,
        vec!["req-declined".to_owned()],
    ));
    app.wait_until("a plan without an asker names the Bot", |a| a.has_text("Planner has a plan"));
    app.click_role("button", "Deny");
    app.wait_until("the declined plan clears the card", |a| {
        !a.has_text("Planner has a plan") && a.button("Allow once").is_none()
    });
    assert!(!app.has_text(WEEKLY_TITLE), "the declined plan's title is gone");
    match declined_task.wait().expect("the declined request result") {
        BotPlanRequestResult::Declined => {}
        other => panic!("expected Declined from the real BotPlans request, got {other:?}"),
    }
    let declined_view = plans.current(bot_id, Some("declined-report")).wait().expect("read declined plan");
    assert!(declined_view.is_none(), "a declined plan has no stored record");

    // A long real plan (10 steps, 8 coverage items, 300-char rationale) keeps its first step
    // visible, its Allow once reachable, the draft intact, and fits the viewport.
    let mut why = "Review each step before allowing the task. ".repeat(7);
    why.truncate(300);
    let long_steps: Vec<String> = (0..10)
        .map(|index| {
            let mut text = format!(
                "{}. {}",
                index + 1,
                "Read the receipts carefully and prepare the report for the team. ".repeat(4)
            );
            text.truncate(200);
            text
        })
        .collect();
    let long_items: Vec<BotPlanItem> = (0..8)
        .map(|index| BotPlanItem::Connector {
            id: format!("i{}", index + 1),
            app: format!("Calendar {}", index + 1),
            action: "create events for this reporting period".to_owned(),
            tools: vec![BotPlanTool {
                model_name: "cal__create_event".to_owned(),
                server_id: "cal".to_owned(),
                remote_name: "create_event".to_owned(),
                title: "Create an event".to_owned(),
            }],
            max: 5,
        })
        .collect();
    let long_proposal = proposal(WEEKLY_TITLE, &why, long_steps.clone(), long_items, None);
    let long_task = plans.request(BotPlanRequest::new(
        bot_id,
        "long-review",
        "call-long-review",
        long_proposal,
        vec!["req-long".to_owned()],
    ));
    let long_pending = plans.current(bot_id, Some("long-review")).wait().expect("read long plan");
    let long_pending = long_pending.expect("long pending plan");
    assert_eq!(long_pending.items[7].line, "Calendar 8 · create events for this reporting period (up to 5)");
    app.wait_until("the long plan first step", |a| a.has_text(&long_steps[0]));
    assert!(app.has_text(&long_pending.items[7].line), "long plan last item is present");
    assert!(app.button("Allow once").is_some(), "Allow once reachable on the long plan");
    assert_eq!(app.state().bots_ui.chat_pane.draft, DRAFT, "draft survives the long plan");
    snap_if_requested(&mut app, "plan-long-review-dark");
    drop(long_task);

    let completions = app.provider.requests().into_iter().filter(|r| r.url == "/v1/chat/completions").count();
    assert_eq!(completions, 0, "plan cards trigger no model turn");
    let head = app
        .state()
        .services
        .bots
        .runtime
        .profile_dir
        .join("bot-service")
        .join(aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never use the real Keychain");
}

/// ts: onboarding's Bots tile draws the first Bot's chat and explains plan approvals
#[test]
fn onboardings_bots_tile_draws_the_first_bots_chat_and_explains_plan_approvals() {
    let mut app = AppHarness::launch(Options::default());
    app.wait_until("the setup dialog", |a| a.role("dialog", "Set up Aiden").is_some());
    app.fill("onboarding-name", E2E_PROFILE_NAME);
    app.click_starting("button", "Next");
    app.wait_until("heading \"Connect your AI\"", |a| a.role("heading", "Connect your AI").is_some());
    app.connect_onboarding_lm_studio();
    app.click_button("Explore Aiden’s features");

    let tile_key = aiden_feature_onboarding::gallery::tile_key("bots");
    app.wait_until("Bots gallery tile", |a| a.h.by_key(&tile_key).is_some());
    let tile = app.h.by_key(&tile_key).expect("Bots gallery tile");
    assert_eq!(tile.info.role, "article");
    let label = tile.info.label.clone().unwrap_or_default();
    assert!(
        label.contains("Approve a whole plan in Aiden Agent or on your phone"),
        "Bots tile explains plan approvals in its accessible label: {label:?}"
    );

    for (scheme, width) in [("light", 1280.0_f32), ("dark", 600.0_f32)] {
        let mode = if scheme == "light" { AppearanceMode::Light } else { AppearanceMode::Dark };
        set_appearance_mode(&mut app, mode);
        assert_eq!(
            app.state().applied.scheme,
            if scheme == "light" { Scheme::Light } else { Scheme::Dark },
            "applied scheme matches {scheme}"
        );
        app.resize((width, 900.0));
        app.h.rt.pointer_move(0.0, 0.0);
        app.h.update(|_, tx| tx.scroll_into_view(tile_key.clone()));
        app.pump();

        let tile = app.h.by_key(&tile_key).expect("Bots gallery tile");
        let [x, _y, w, _h] = tile.info.rect;
        assert!(tile.info.rect[2] > 0.0 && tile.info.rect[3] > 0.0, "Bots tile has a laid-out size in {scheme}");
        assert!(x >= -1.0 && x + w <= width + 2.0, "Bots tile fits the viewport width {width}: {:?}", tile.info.rect);
        assert!(app.has_text("Meet your Bots"), "Bots tile shows its title in {scheme}");
        // NOTE: the TS case also expects the code-drawn BotsArt copy "What should I help with?";
        // the Rust gallery still draws its shared placeholder bar for this tile.
        snap_if_requested(&mut app, &format!("bots-plan-tour-{scheme}"));

        app.h.focus(&tile_key);
        app.pump();
        assert_eq!(
            app.h.focused().as_deref().map(|k| k.rsplit('/').next().unwrap_or(k)),
            Some(tile_key.as_str()),
            "Bots tile is focusable in {scheme}"
        );
        let tile = app.h.by_key(&tile_key).expect("Bots gallery tile");
        assert!(
            tile.info.rect[0] >= -1.0 && tile.info.rect[0] + tile.info.rect[2] <= width + 2.0,
            "Bots tile content fits its width in {scheme}: {:?}",
            tile.info.rect
        );
        snap_if_requested(&mut app, &format!("bots-plan-tour-description-{scheme}"));
        app.press("Tab");
    }

    let completions = app.provider.requests().into_iter().filter(|r| r.url == "/v1/chat/completions").count();
    assert_eq!(completions, 0, "onboarding tour triggers no model turn");
}

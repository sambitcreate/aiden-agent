//! port-of: tests/e2e/bot-access-requests.spec.ts
//!
//! End-to-end tests for Bot access-request cards and repeated approval cards -> Settings → Approvals,
//! driven over the real desktop [`aiden_e2e::AppHarness`], real `BotApplicationService` /
//! `BotAccessRequests` / `BotApprovals` / `SessionBotLiveProjection`, mounted `/bots/<id>` Rune
//! chat pane, and Settings → Approvals (`aiden_approvals::rules_page::ApprovalRuleBook`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::let_underscore_must_use)]

use std::sync::{Arc, mpsc};
use std::time::Duration;

use aiden_approvals::approval_rules::ApprovalRuleRowRef;
use aiden_bot_runtime::bot_access_requests::{
    BotAccessChoice, BotAccessDecision, BotAccessGrant, BotAccessOwner, BotAccessRequestInput, BotAccessTarget,
};
use aiden_bot_runtime::bot_allow_list::{BotApprovalSettlementContext, BotApprovalSettlementInput};
use aiden_bot_runtime::bot_approval_tallies::{BotApprovalAnswer, BotApprovalDecision, BotApprovalSource};
use aiden_bot_runtime::bot_approvals::{
    AssertCurrent, BotApprovalOffer, BotApprovalRequest, BotApprovalRequirements, BotApprovalRuleRemember,
};
use aiden_bot_runtime::contracts::BotAccessAuthorization;
use aiden_bot_runtime::error::{BotResult, BotSignal};
use aiden_bots::application_service::{AppBotAccessUpdate, CreateBotApplicationInput};
use aiden_bots::capability::shared::{BotCustomSelection, BotFileScopeKind};
use aiden_bots::capability::state_checkpoint::BOT_CAPABILITY_STATE_HEAD_FILE;
use aiden_bots::folder_grant_journal::{BotFolderApprovalTally, BotFolderGrantInput, FolderIdentity};
use aiden_bots::plans::domain::{BotAccessResolution, bot_access_root_inventory_revision, resolve_bot_access_target};
use aiden_bots::plans::model::AccessIdentity;
use aiden_bots::types::BotCreateInput;
use aiden_core::{Clock as _, Platform, SystemClock};
use aiden_desktop::bots::file_access::plan_target_deps;
use aiden_desktop::bots::runtime::DESKTOP_AUDIENCE_ID;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_settings::SettingsHost as _;
use aiden_shared::tool_approval_scope::BotApprovalRuleTarget;
use aiden_theme::{AppearanceMode, ReduceMotionPref};

const ACCESS_WHY: &str = "To sort this year's receipts without changing the rest of your Documents folder.";

/// Creates a real Bot with custom access (Bot home only, no full-Mac grant) through
/// `BotApplicationService` without running a self-introduction turn, so zero LLM completions fire.
pub(crate) fn create_custom_bot(app: &mut AppHarness, name: &str) -> String {
    create_custom_bot_with(app, name, &[])
}

/// [`create_custom_bot`] that may also use the connectors with these names.
pub(crate) fn create_custom_bot_with(app: &mut AppHarness, name: &str, connectors: &[&str]) -> String {
    app.wait_until("Bot capability store initialized", |a| a.state().services.bots.access_notice().is_ok());
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("acknowledge bot access notice");
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    runtime.app_service.initialize().expect("initialize bot application service");
    let catalog = runtime.capability_catalog_snapshot().expect("capability catalog snapshot");
    let (provider_id, model_id) = catalog
        .catalog
        .providers
        .iter()
        .find_map(|p| p.models.first().map(|m| (p.id.clone(), m.id.clone())))
        .expect("configured provider in capability catalog");
    let bot_home_scope = catalog
        .catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == BotFileScopeKind::BotHome)
        .map(|scope| scope.id.clone())
        .expect("bot_home file scope");
    let connection_ids = connectors.iter().map(|name| {
        let found = catalog.catalog.connections.iter().find(|connection| connection.label == *name);
        found.unwrap_or_else(|| panic!("no connector {name}: {:?}", catalog.catalog.connections)).id.clone()
    });
    let connection_ids = connection_ids.collect();
    let bot = runtime
        .app_service
        .create_bot(CreateBotApplicationInput {
            audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
            bot_id: None,
            bot: BotCreateInput::new(name, format!("You are {name}.")),
            access: Some(AppBotAccessUpdate {
                access_mode: "custom".to_owned(),
                catalog_revision: catalog.catalog.revision,
                confirmed_foreground: None,
                web_search_enabled: None,
                provider_id: None,
                model_id: None,
                vision_model: None,
                custom: Some(BotCustomSelection {
                    provider_id,
                    model_id,
                    file_scope_ids: vec![bot_home_scope],
                    shell_enabled: false,
                    connection_ids,
                    skill_ids: Vec::new(),
                    other_capability_ids: Vec::new(),
                }),
            }),
            grant_full_web_search: false,
            preset_id: None,
            source: None,
        })
        .expect("create custom bot");

    // E2E profiles must never create a real Keychain rollback checkpoint.
    let head = runtime.profile_dir.join("bot-service").join(BOT_CAPABILITY_STATE_HEAD_FILE);
    assert!(!head.exists(), "an e2e profile must never use the real Keychain");

    bot.id
}

fn open_bot_chat_via_ui(app: &mut AppHarness, name: &str) {
    app.click_role("button", "Bots");
    app.wait_until("Bots nav", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", name);
    let expected = name.to_owned();
    app.wait_until("Bot chat live snapshot attached", |a| {
        a.state().bots_ui.chat_pane.bot_found
            && a.state().bots_ui.chat_pane.bot_name == expected
            && a.state().bots_ui.chat_pane.snapshot().is_some()
    });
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

fn assert_card_fits_viewport(app: &AppHarness, key: &str, width: f32) {
    let node = app.h.by_key(key).unwrap_or_else(|| panic!("expected node {key:?}"));
    let [x, _y, w, _h] = node.info.rect;
    assert!(
        x >= -1.0 && x + w <= width + 2.0,
        "card {key:?} overflows viewport width {width}: rect={:?}",
        node.info.rect
    );
}

fn is_key_disabled(app: &AppHarness, key: &str) -> bool {
    let node = app.h.by_key(key).unwrap_or_else(|| panic!("expected node {key:?}"));
    let name = node.name().unwrap_or_default();
    app.is_disabled("button", name)
}

pub(crate) fn spawn_access_request(
    app: &AppHarness,
    input: BotAccessRequestInput,
) -> mpsc::Receiver<BotResult<BotAccessDecision>> {
    let requests = Arc::clone(&app.state().services.bots.runtime.services.access_requests);
    let handle = app.state().services.background.as_ref().expect("background tokio runtime").runtime.handle().clone();
    let (tx, rx) = mpsc::channel();
    handle.spawn(async move {
        let result = requests.request(input).await;
        let _ = tx.send(result);
    });
    rx
}

/// Gives the Bot a folder of the profile's own Documents, as Always on a folder card does.
pub(crate) fn share_folder(app: &AppHarness, bot_id: &str, name: &str, answer: Option<BotFolderApprovalTally>) {
    let folder = app.paths().home.join("Documents").join(name);
    std::fs::create_dir_all(&folder).expect("create the folder");
    let paths = &app.state().paths;
    let deps = plan_target_deps(paths.home.clone(), paths.user_data.clone(), paths.config_dir.clone());
    let BotAccessResolution::Folder { root, device, inode, .. } =
        resolve_bot_access_target(&format!("~/Documents/{name}"), &deps).expect("resolve the folder")
    else {
        panic!("~/Documents/{name} is a folder");
    };
    let runtime = Arc::clone(&app.state().services.bots.runtime);
    let policy = runtime.capability_store.get_bot_policy(bot_id).expect("Bot policy");
    let folder_path = root.to_string_lossy().into_owned();
    runtime
        .app_service
        .grant_bot_folder(
            BotFolderGrantInput {
                audience_id: DESKTOP_AUDIENCE_ID.to_owned(),
                bot_id: bot_id.to_owned(),
                expected_inventory_revision: Some(bot_access_root_inventory_revision(&[], &folder_path)),
                folder_path,
                root_id: None,
                expected_revision: policy.revision,
                expected_identity: FolderIdentity { device, inode },
                operation_id: format!("share-{name}"),
                approval_tally: answer,
            },
            None,
        )
        .expect("share the folder");
}

pub(crate) fn fresh_owner() -> BotAccessOwner {
    let validate: AssertCurrent = Arc::new(|| Box::pin(async { Ok(()) }));
    BotAccessOwner { signal: BotSignal::new(), deadline: SystemClock::new().now_ms() + 120_000, validate }
}

/// ts: access cards keep their scope visible and wait for the host's answer
#[test]
fn access_cards_keep_their_scope_visible_and_wait_for_the_hosts_answer() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    let bot_id = create_custom_bot(&mut app, "Planner");

    // Create a real Taxes folder under the e2e profile's fake home and resolve it through the real
    // Bot access target resolver so device/inode identity matches `grant_bot_folder`.
    let taxes_dir = app.paths().home.join("Documents").join("Taxes");
    std::fs::create_dir_all(&taxes_dir).expect("create Taxes dir");
    let deps = plan_target_deps(
        app.state().paths.home.clone(),
        app.state().paths.user_data.clone(),
        app.state().paths.config_dir.clone(),
    );
    let BotAccessResolution::Folder { root: taxes_root, device, inode, .. } =
        resolve_bot_access_target("~/Documents/Taxes", &deps).expect("resolve Taxes target")
    else {
        panic!("expected ~/Documents/Taxes to resolve as a folder");
    };
    let taxes_path = taxes_root.to_string_lossy().into_owned();
    let taxes_identity = AccessIdentity { device, inode };

    open_bot_chat_via_ui(&mut app, "Planner");

    // 1. Register a real pending folder access request on `runtime.services.access_requests`.
    // Its grant names another folder than the card, so the host refuses the first `Always`
    // (`bot-access-authorization.ts:192-207`), leaving the card open for a retry with `Allow once`
    // while the real `live_projection` drives the UI.
    let policy_rev =
        app.state().services.bots.runtime.capability_store.get_bot_policy(&bot_id).expect("bot policy").revision;
    let rx_1 = spawn_access_request(
        &app,
        BotAccessRequestInput {
            bot_id: bot_id.clone(),
            tool_call_id: "access-call-1".to_owned(),
            logical_request_id: "logical-taxes-1".to_owned(),
            target: BotAccessTarget::Folder,
            label: "Taxes".to_owned(),
            place: Some("~/Documents/Taxes".to_owned()),
            why: ACCESS_WHY.to_owned(),
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
            approval_count: None,
            authorization: BotAccessAuthorization {
                policy_revision: policy_rev.clone(),
                request_ids: vec!["req-taxes-1".to_owned()],
                target: BotAccessTarget::Folder,
                root: taxes_path.clone(),
                identity: Some(taxes_identity.clone()),
                root_id: None,
                choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
                inventory_revision: Some(bot_access_root_inventory_revision(&[], &taxes_path)),
            },
            grant: Some(BotAccessGrant { folder_path: format!("{taxes_path}/Other"), root_id: None }),
            owner: Some(fresh_owner()),
            signal: None,
        },
    );

    // Wait for `SessionBotLiveProjection` -> `BotLiveFeed` to render the real ask card.
    app.wait_until("Taxes access card visible", |a| a.role("group", "Planner wants to use Taxes").is_some());
    assert!(app.has_text("~/Documents/Taxes"), "folder place visible");
    assert!(app.has_text(ACCESS_WHY), "access reason visible");
    assert!(!app.has_text("LM Studio (local) added."), "onboarding toast not lingering");

    // Keyboard Tab order across the ask card: Deny -> Allow once -> More ways to allow.
    app.h.focus("bcp-access-deny");
    app.pump();
    assert_eq!(app.h.focused().as_deref(), Some("bcp-access-deny"));
    app.press("Tab");
    assert_eq!(app.h.focused().as_deref(), Some("bcp-access-once"));
    app.press("Tab");
    assert_eq!(app.h.focused().as_deref(), Some("bcp-access-more"));

    // Light @ 1280px and Dark @ 600px: card stays visible and within viewport without overflow.
    for (mode, width) in [(AppearanceMode::Light, 1280.0_f32), (AppearanceMode::Dark, 600.0_f32)] {
        set_appearance_mode(&mut app, mode);
        app.resize((width, 900.0));
        app.pump();
        assert!(app.button("Allow once").is_some(), "Allow once visible in {mode:?} @ {width}px");
        assert_card_fits_viewport(&app, "bcp-access-card", width);
    }

    // Restore 1280px width so the inline menuitem beside the action row sits inside the viewport.
    app.resize((1280.0, 900.0));
    app.pump();

    // Open "More ways to allow" and click "Always for this folder" through the real UI button ->
    // `bots:answerAccessRequest`. The host saves nothing, an error toast says so, the card stays open
    // and "Allow once" works again.
    app.click_key("bcp-access-more");
    app.wait_until("Always menuitem visible", |a| a.h.by_key("bcp-access-always").is_some());
    app.click_key("bcp-access-always");

    app.wait_until("host failure surfaces toast and re-enables Allow once", |a| {
        a.has_text_containing("That answer doesn't match the card.") && !is_key_disabled(a, "bcp-access-once")
    });
    assert!(
        rx_1.try_recv().is_err(),
        "failed Always answer must leave the access request pending for the host's next answer"
    );

    // Retry with real "Allow once": `DesktopAccessRequestPort` records the run-access grant,
    // settles the request with `Once`, and `live_projection` hides the card.
    app.click_key("bcp-access-once");
    app.wait_until("access card hides after Allow once", |a| a.h.by_key("bcp-access-card").is_none());
    let decision_1 =
        rx_1.recv_timeout(Duration::from_secs(5)).expect("first access request settled").expect("Allow once succeeded");
    assert_eq!(decision_1.choice, BotAccessChoice::Once);
    assert!(
        app.state()
            .services
            .bots
            .runtime
            .services
            .run_access
            .location(&bot_id, &[Some("req-taxes-1".to_owned())], &policy_rev)
            .is_some(),
        "Allow once must record a real BotRunAccess grant"
    );
    assert!(app.h.by_key("bcp-composer").is_some(), "composer remains ready after card hides");

    // 2. Whole-Mac request offers only Deny and Allow once (never "More ways to allow").
    let rx_2 = spawn_access_request(
        &app,
        BotAccessRequestInput {
            bot_id: bot_id.clone(),
            tool_call_id: "access-call-2".to_owned(),
            logical_request_id: "logical-whole-mac".to_owned(),
            target: BotAccessTarget::WholeMac,
            label: "your whole Mac".to_owned(),
            place: None,
            why: ACCESS_WHY.to_owned(),
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
            approval_count: None,
            authorization: BotAccessAuthorization {
                policy_revision: policy_rev.clone(),
                request_ids: vec!["req-whole-mac".to_owned()],
                target: BotAccessTarget::WholeMac,
                root: "/".to_owned(),
                identity: None,
                root_id: None,
                choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
                inventory_revision: None,
            },
            grant: None,
            owner: Some(fresh_owner()),
            signal: None,
        },
    );
    app.wait_until("whole Mac access card visible", |a| {
        a.role("group", "Planner wants to use your whole Mac").is_some()
    });
    assert!(app.h.by_key("bcp-access-more").is_none(), "whole_mac must never offer Always");

    app.click_key("bcp-access-deny");
    app.wait_until("whole Mac card hides after Deny", |a| a.h.by_key("bcp-access-card").is_none());
    let decision_2 =
        rx_2.recv_timeout(Duration::from_secs(5)).expect("whole Mac request settled").expect("Deny succeeded");
    assert_eq!(decision_2.choice, BotAccessChoice::NotNow);

    // 3. A future folder request with the current inventory revision answered with "Always"
    // persists the folder through `grant_bot_folder`, updates the Bot policy, and hides the card.
    let current_inv_rev = bot_access_root_inventory_revision(&[], &taxes_path);
    let rx_3 = spawn_access_request(
        &app,
        BotAccessRequestInput {
            bot_id: bot_id.clone(),
            tool_call_id: "access-call-3".to_owned(),
            logical_request_id: "logical-taxes-always".to_owned(),
            target: BotAccessTarget::Folder,
            label: "Taxes".to_owned(),
            place: Some("~/Documents/Taxes".to_owned()),
            why: ACCESS_WHY.to_owned(),
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
            approval_count: None,
            authorization: BotAccessAuthorization {
                policy_revision: policy_rev.clone(),
                request_ids: vec!["req-taxes-3".to_owned()],
                target: BotAccessTarget::Folder,
                root: taxes_path.clone(),
                identity: Some(taxes_identity),
                root_id: None,
                choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
                inventory_revision: Some(current_inv_rev),
            },
            grant: Some(BotAccessGrant { folder_path: taxes_path, root_id: None }),
            owner: Some(fresh_owner()),
            signal: None,
        },
    );
    app.wait_until("future Taxes access card visible", |a| a.role("group", "Planner wants to use Taxes").is_some());
    app.click_key("bcp-access-more");
    app.wait_until("Always menuitem visible", |a| a.h.by_key("bcp-access-always").is_some());
    app.click_key("bcp-access-always");
    app.wait_until("future access card hides after Always", |a| a.h.by_key("bcp-access-card").is_none());

    let decision_3 =
        rx_3.recv_timeout(Duration::from_secs(5)).expect("future folder request settled").expect("Always succeeded");
    assert_eq!(decision_3.choice, BotAccessChoice::Always);
    // Only a folder saved for a turn that can no longer use it says "saved for future"
    // (`bot-access-authorization.ts:207-216`); this turn goes on with it.
    assert_eq!(decision_3.saved_for_future, None);

    let updated_policy =
        app.state().services.bots.runtime.capability_store.get_bot_policy(&bot_id).expect("updated bot policy");
    assert_ne!(updated_policy.revision, policy_rev, "Always folder grant advances the Bot policy revision");
    assert!(
        updated_policy.custom.as_ref().is_some_and(|c| c.file_scope_ids.len() >= 2),
        "Always folder grant adds the Taxes folder scope to the Bot policy"
    );

    let completions = app.provider.requests().into_iter().filter(|r| r.url == "/v1/chat/completions").count();
    assert_eq!(completions, 0, "no model completions triggered");
}

/// ts: a card's Always becomes a row in Settings → Approvals, and Remove takes it away
#[test]
fn a_cards_always_becomes_a_row_in_settings_approvals_and_remove_takes_it_away() {
    let mut app = AppHarness::launch(Options::default().with_platform(Platform::MacOs));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    let bot_id = create_custom_bot(&mut app, "Ada");
    open_bot_chat_via_ui(&mut app, "Ada");

    share_folder(&app, &bot_id, "Taxes", None);

    // Register a real pending approval on `runtime.approvals` so clicking "Always allow for Ada"
    // routes through `BotChatEffect::Approve` -> `runtime.approvals.decide(...)` and settles the
    // real pending request.
    let approvals = Arc::clone(&app.state().services.bots.runtime.approvals);
    let handle = app.state().services.background.as_ref().expect("background tokio runtime").runtime.handle().clone();
    let (approval_tx, approval_rx) = mpsc::channel::<BotResult<BotApprovalDecision>>();
    let mut req = BotApprovalRequest::new(
        &bot_id,
        "ordinary-approval",
        "calendar-call",
        "calendar_create",
        "Create the project review event",
        "fp-calendar-create",
    );
    req.always = Some(BotApprovalOffer { key: "calendar-create".to_owned(), count: 3 });
    handle.spawn(async move {
        let decision = approvals.request(req).await;
        let _ = approval_tx.send(decision);
    });
    app.wait_until("pending approval registered in BotApprovals", |a| {
        !a.state().services.bots.runtime.approvals.pending(Some(&bot_id)).is_empty()
    });

    // The open chat picks the waiting card up by itself.
    let expected_card_label = "Request from Ada: Review before Calendar create";
    app.wait_until("the approval card is shown", |a| a.role("region", expected_card_label).is_some());
    assert!(app.has_text_containing("You’ve allowed this 3 times in the last 2 weeks."));

    // Unsent composer draft typed through the real composer must survive the approval interaction.
    app.fill("bcp-composer", "Keep this unsent draft");
    assert_eq!(app.state().bots_ui.chat_pane.draft, "Keep this unsent draft");

    for (mode, width) in [(AppearanceMode::Light, 1280.0_f32), (AppearanceMode::Dark, 600.0_f32)] {
        set_appearance_mode(&mut app, mode);
        app.resize((width, 900.0));
        app.pump();
        assert!(app.h.by_key("bcp-appr-more").is_some(), "More ways to allow visible in {mode:?} @ {width}px");
        assert_card_fits_viewport(&app, "bcp-approval-card", width);
    }

    // Restore 1280px width so the inline menuitem sits cleanly inside the viewport.
    app.resize((1280.0, 900.0));
    app.pump();

    // Keyboard navigation: Deny -> Allow once -> More ways to allow -> open menu -> Always allow for Ada.
    app.h.focus("bcp-appr-deny");
    app.pump();
    app.press("Tab");
    app.press("Tab");
    assert_eq!(app.h.focused().as_deref(), Some("bcp-appr-more"));
    app.click_key("bcp-appr-more");
    app.wait_until("Always menuitem visible", |a| a.h.by_key("bcp-appr-always").is_some());
    let always_node = app.h.by_key("bcp-appr-always").expect("always menuitem");
    assert!(
        always_node.name().is_some_and(|n| n.starts_with("Always allow for Ada")),
        "expected Always allow for Ada, got {:?}",
        always_node.name()
    );

    // Click the real "Always allow for Ada" menuitem -> `BotChatEffect::Approve` ->
    // `runtime.approvals.decide("ordinary-approval", "allow", Some("always"), None)` ->
    // `on_approve_results` -> toast "Always allow requested." with "Manage" button.
    app.click_key("bcp-appr-always");
    app.wait_until("approval toast appears", |a| a.has_text("Always allow requested."));
    assert!(!app.has_text("Ada won’t ask about this again."));
    assert_eq!(app.state().bots_ui.chat_pane.draft, "Keep this unsent draft");

    let settled = approval_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("BotApprovals request settled")
        .expect("Always approval succeeded");
    assert_eq!(settled.answer, BotApprovalAnswer::AllowAlways);
    assert_eq!(settled.source, BotApprovalSource::Person);

    // The run that asked records the answer, as the tool gate does after any card.
    let allow_list = Arc::clone(&app.state().services.bots.runtime.allow_list);
    let target =
        BotApprovalRuleTarget::Connection { server_id: "calendar".to_owned(), tool: "create_event".to_owned() };
    let (saved_tx, saved_rx) = mpsc::channel();
    let saved_bot = bot_id.clone();
    handle.spawn(async move {
        let consent_revision = allow_list.consent_revision(&saved_bot, &target).await.expect("consent revision");
        let input = BotApprovalSettlementInput {
            bot_id: saved_bot,
            hint_eligible: None,
            remember: BotApprovalRuleRemember {
                target: target.clone(),
                title: "Calendar · Create event".to_owned(),
                offer: Some(3),
            },
            requirements: Some(BotApprovalRequirements {
                target,
                requirements_fingerprint: "req-calendar-create".to_owned(),
                consent_revision,
                authorization_fingerprint: settled.authorization_fingerprint.clone(),
                matched_rule_id: None,
            }),
            decision: settled,
        };
        // The run is still the one that asked, so the rule may be published.
        let context =
            BotApprovalSettlementContext { validate_publication: Some(Arc::new(|| Box::pin(async { Ok(()) }))) };
        let _ = saved_tx.send(allow_list.settle(input, Some(context)).await);
    });
    let settlement = saved_rx.recv_timeout(Duration::from_secs(5)).expect("settled").expect("allowance saved");
    assert!(settlement.publication.is_some(), "Always is remembered: {settlement:?}");

    // Click the toast's real "Manage" button -> `OpenApprovalsSettings` -> Settings → Approvals
    // directly (matches the TS spec and does not depend on sidebar visibility after a 600px resize).
    app.resize((1280.0, 1400.0));
    app.pump();
    app.click_button("Manage");
    app.wait_until("Approvals page", |a| a.h.by_key("approval-rules-group-allow").is_some());
    app.pump();

    // What Ada was allowed is listed as Ada's own, and the shared folder beside it.
    let row = app
        .state()
        .approval_rules
        .rows
        .iter()
        .find(|row| matches!(&row.row_ref, ApprovalRuleRowRef::BotAllow { bot_id: owner, .. } if *owner == bot_id))
        .cloned()
        .expect("Ada's allowance is listed");
    assert_eq!((row.scope.kind.as_str(), row.scope.label.as_deref()), ("bot", Some("Ada")));
    assert!(app.has_text(&row.title), "{}", row.title);
    assert!(app.has_text_containing("Only for Ada"));
    let folder_title = app
        .state()
        .approval_rules
        .rows
        .iter()
        .find(|row| matches!(row.row_ref, ApprovalRuleRowRef::BotFolder { .. }))
        .map(|row| row.title.clone())
        .expect("Ada's folder is listed");
    assert!(folder_title.contains("Taxes"), "{folder_title}");

    // Remove takes the standing permission away, not only its row.
    app.click_button(&format!("Remove: {}", row.title));
    app.wait_until("the allowance is gone", |a| !a.has_text(&row.title));
    assert!(app.state().services.rules.list_bot(Some(&bot_id)).expect("Bot rules").is_empty());
    app.click_button(&format!("Remove: {folder_title}"));
    app.wait_until("the folder is gone", |a| !a.has_text(&folder_title));
    let policy = app.state().services.bots.runtime.capability_store.get_bot_policy(&bot_id).expect("Ada's access");
    assert_eq!(policy.custom.expect("custom access").file_scope_ids.len(), 1, "only Ada's own folder is left");
    // #1134: once zero standing rules remain, empty groups fold behind the Rules disclosure.
    assert!(app.has_text_containing("No standing rules yet"));
    app.click_key("approval-rules-empty-fold");
    app.h.settle();
    assert!(app.has_text_containing("Nothing yet."));

    let completions = app.provider.requests().into_iter().filter(|r| r.url == "/v1/chat/completions").count();
    assert_eq!(completions, 0, "no model completions triggered");
}

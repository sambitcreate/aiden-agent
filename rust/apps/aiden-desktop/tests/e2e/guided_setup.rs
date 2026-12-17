//! port-of: tests/e2e/guided-setup.spec.ts

use aiden_desktop::providers::services::install_memory_keyring_for_test;
use aiden_e2e::{AppHarness, E2E_PROFILE_NAME, Options};
use aiden_feature_approvals::{Decision, PendingApproval, ReplyState};
use aiden_feature_onboarding::view::NAME_KEY;

/// ts: onboarding groups connection methods and validates custom setup
#[test]
fn onboarding_groups_connection_methods_and_validates_custom_setup() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());
    app.fill(NAME_KEY, E2E_PROFILE_NAME);
    app.click_starting("button", "Next");
    app.wait_until("Connect your AI heading", |a| a.role("heading", "Connect your AI").is_some());

    for prefix in ["I have an account", "I have an API key", "I run a local model"] {
        assert!(
            app.all("button").iter().any(|b| b.name().is_some_and(|n| n.starts_with(prefix))),
            "method button starting with {prefix:?} is visible"
        );
    }
    assert!(app.button("Custom endpoint").is_none(), "Custom endpoint hidden until Advanced connection opens");

    app.click_key("chooser-advanced");
    app.wait_until("Custom endpoint visible", |a| a.button("Custom endpoint").is_some());
    app.click_button("Custom endpoint");

    let custom_dialog = "Configure Custom Provider";
    app.wait_until("Configure Custom Provider dialog", |a| a.role("dialog", custom_dialog).is_some());
    app.click_button("Save");
    app.wait_until("validation error notice", |a| {
        a.has_text("Discover models and choose an available default before continuing.")
    });
    app.click_button("Cancel");
    app.wait_until("dialog closed", |a| a.role("dialog", custom_dialog).is_none());
    assert!(app.role("heading", "Connect your AI").is_some(), "returned to Connect your AI");
}

/// ts: skipping provider setup leaves a route to Providers
#[test]
fn skipping_provider_setup_leaves_a_route_to_providers() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());
    app.fill(NAME_KEY, E2E_PROFILE_NAME);
    app.click_starting("button", "Next");
    app.wait_until("Connect your AI heading", |a| a.role("heading", "Connect your AI").is_some());

    app.click_button("Set up later");
    app.wait_until("Provider setup skipped", |a| a.has_text("Provider setup skipped"));
    app.click_button("Start using Aiden");
    app.wait_until("onboarding hidden", |a| a.h.by_key("onboarding-panel").is_none());

    app.wait_until("No workspace headline", |a| a.has_text("What’s on your mind?"));
    // `getByRole("button", { name: "Choose a workspace" })` matches a substring of the name.
    let picker = app
        .all("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.contains("Choose a workspace")))
        .expect("Choose a workspace button");
    let picker_text: String = app
        .h
        .elements()
        .iter()
        .filter(|e| e.path.starts_with(&format!("{}/", picker.info.path)) && !e.exiting)
        .filter_map(|e| e.text.clone())
        .collect();
    assert_eq!(picker_text, "No workspace", "the workspace picker reads No workspace");
    app.wait_until("Connect a provider button", |a| a.button("Connect a provider").is_some());
    app.click_button("Connect a provider");
    app.wait_until("Providers page Connect AI button", |a| {
        a.all("button").iter().any(|b| b.name().is_some_and(|n| n == "Connect AI" || n == "Connect another AI"))
    });
}

/// ts: classifier approval lets users inspect late payload fields before denying
#[test]
fn classifier_approval_lets_users_inspect_late_payload_fields_before_denying() {
    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default());
    app.finish_lm_studio_onboarding();

    let state = aiden_json::to_string(&aiden_json::json!({
        "early": "x".repeat(20_000),
        "late": "PRIVATE-LATE-FIELD",
    }));
    let questions = aiden_json::to_string(&aiden_json::json!({
        "verdict": {
            "type": "bool",
            "instructions": "Inspect every field",
            "criteria": { "true": "Accept", "false": "Reject" }
        }
    }));

    let mut pending = PendingApproval::new("classifier-inspection", "classify", "Classify structured data");
    pending.details = Some(aiden_json::json!({
        "kind": "model-classification",
        "providerId": "research",
        "providerLabel": "Research team",
        "modelId": "judge",
        "stateJson": state,
        "questionsJson": questions,
        "stateBytes": state.len(),
        "questionsBytes": questions.len(),
        "payloadComplete": true,
    }));
    app.h.update(|s, _| s.approvals.present(pending, 1));
    app.pump();

    assert!(
        app.h.elements().iter().any(|e| e
            .text
            .as_deref()
            .is_some_and(|t| t.contains("Send the state and questions below to Research team"))),
        "classifier header visible"
    );

    app.click_key("approval-classifier-state-toggle");
    app.wait_until("Complete classification state", |a| a.h.by_key("approval-classifier-state").is_some());
    let state_node = app.h.by_key("approval-classifier-state").expect("state inspector");
    assert_eq!(state_node.name(), Some("Complete classification state"));
    assert_eq!(state_node.info.text.as_deref(), Some(state.as_str()));
    assert!(state_node.info.text.as_deref().unwrap_or_default().contains("PRIVATE-LATE-FIELD"));
    app.h.focus("approval-classifier-state");
    app.pump();
    app.press("mod+End");
    assert_eq!(app.h.focused().as_deref(), Some("approval-classifier-state"), "the inspector keeps focus");

    app.click_key("approval-classifier-questions-toggle");
    app.wait_until("Complete classification questions", |a| a.h.by_key("approval-classifier-questions").is_some());
    let q_node = app.h.by_key("approval-classifier-questions").expect("questions inspector");
    assert_eq!(q_node.name(), Some("Complete classification questions"));
    assert_eq!(q_node.info.text.as_deref(), Some(questions.as_str()));

    // Read the decision as it leaves the card (TS records what `chat:approve` received). The
    // injected approval is not registered with the gate, which answers "no longer waiting" at
    // once, and the click's own frame polls again after its handler, so the gate's answers wait
    // in a parked channel until the decision is read. As Playwright's `click()`, wait for Deny to
    // take clicks first: the card is still growing open from the questions inspector.
    app.wait_until("Deny to take clicks", |a| a.button("Deny").is_some_and(|n| a.hittable(&n)));
    // Parking the channel is plain state, not a commit: no frame runs between reading the
    // button's rect and the click.
    let answers = std::mem::replace(&mut app.h.rt.state.services.events, std::sync::mpsc::channel().1);
    let deny = app.button("Deny").expect("Deny button");
    app.h.click_node(&deny);
    let decided = app.state().approvals.reply.state().clone();
    app.h.rt.state.services.events = answers;
    let ReplyState::Deciding(reply) = decided else {
        panic!("Deny sent a decision: {decided:?}");
    };
    assert_eq!((reply.approval_id.as_str(), reply.decision), ("classifier-inspection", Decision::Deny));
    app.wait_until("the gate's answer", |a| a.state().approvals.reply.error_for("classifier-inspection").is_some());

    // Malformed privileged classifier approval (details omitted) cannot be allowed.
    let malformed = PendingApproval::new("missing-classifier-inputs", "classify", "Inputs omitted");
    app.h.update(|s, _| s.approvals.present(malformed, 1));
    app.pump();

    assert!(
        app.has_text("This malformed privileged action cannot be allowed. Deny it to continue."),
        "malformed privileged action notice visible"
    );
    assert!(app.button("Allow once").is_none(), "Allow once button omitted on malformed classifier");
    assert!(app.button("Deny").is_some() && !app.is_disabled("button", "Deny"), "Deny button enabled");
}

/// ts: computer control respects platform support and explains access before enabling
#[test]
fn computer_control_respects_platform_support_and_explains_access_before_enabling() {
    install_memory_keyring_for_test();

    // Non-macOS hides Computers & VMs / Computer Use from Settings navigation.
    let mut linux = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::Linux));
    linux.finish_lm_studio_onboarding();
    linux.click_button("Settings");
    linux.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    assert!(linux.button("Computers & VMs").is_none(), "Computers & VMs hidden on non-macOS");
    assert!(linux.button("Computer Use").is_none(), "Computer Use hidden on non-macOS");
    assert!(linux.role("switch", "Enable Computer Use beta").is_none(), "no Computer Use switch on non-macOS");

    // macOS shows Computer Use (single tab of Computers & VMs in v0.4) and explains access before enabling.
    let mut mac = AppHarness::launch(Options::default().with_platform(aiden_core::Platform::MacOs));
    mac.finish_lm_studio_onboarding();
    mac.click_button("Settings");
    mac.wait_until("Settings navigation", |a| a.role("navigation", "Settings").is_some());
    let nav_label = if mac.button("Computers & VMs").is_some() { "Computers & VMs" } else { "Computer Use" };
    if mac.button(nav_label).is_some_and(|n| !mac.hittable(&n)) {
        mac.h.wheel(aiden_feature_settings::shell::SIDEBAR_SCROLL_KEY, -400.0);
        mac.pump();
        mac.h.settle();
    }
    mac.click_button(nav_label);
    mac.wait_until("Enable Computer Use beta switch", |a| a.role("switch", "Enable Computer Use beta").is_some());
    assert!(!mac.has_state("switch", "Enable Computer Use beta", "checked"));

    mac.click_key(aiden_feature_settings::computer_use::ENABLE_SWITCH_KEY);
    mac.wait_until("Let Aiden help with apps? dialog", |a| a.role("dialog", "Let Aiden help with apps?").is_some());
    assert!(
        mac.has_text_containing("selected AI provider may receive screenshots"),
        "confirmation dialog explains screenshot sharing"
    );

    mac.click_button("Cancel");
    mac.wait_until("dialog closed", |a| a.role("dialog", "Let Aiden help with apps?").is_none());
    assert!(
        !mac.has_state("switch", "Enable Computer Use beta", "checked"),
        "cancelling keeps Computer Use beta disabled"
    );
}

/// ts: the feature tour ${botComputers ? "introduces" : "leaves out"} Bot computers on ${host}
#[test]
fn the_feature_tour_introduces_or_leaves_out_bot_computers_by_host() {
    install_memory_keyring_for_test();

    // Linux leaves out Bot computers while keeping Meet your Bots.
    let mut linux = AppHarness::launch(Options::default().empty().with_platform(aiden_core::Platform::Linux));
    linux.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());
    linux.fill(NAME_KEY, E2E_PROFILE_NAME);
    linux.click_starting("button", "Next");
    linux.wait_until("Connect your AI", |a| a.role("heading", "Connect your AI").is_some());
    linux.click_button("Set up later");
    linux.wait_until("Explore Aiden’s features", |a| a.button("Explore Aiden’s features").is_some());
    linux.click_button("Explore Aiden’s features");
    linux.wait_until("Meet your Bots tile", |a| {
        a.all("article").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Meet your Bots.")))
    });
    assert!(
        !linux.all("article").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Bot computers."))),
        "Linux leaves out Bot computers"
    );

    // On macOS Apple silicon (arm64), Bot computers is introduced with its code-drawn art; on x64 it is left out.
    let mut mac = AppHarness::launch(Options::default().empty().with_platform(aiden_core::Platform::MacOs));
    mac.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());
    mac.fill(NAME_KEY, E2E_PROFILE_NAME);
    mac.click_starting("button", "Next");
    mac.wait_until("Connect your AI", |a| a.role("heading", "Connect your AI").is_some());
    mac.click_button("Set up later");
    mac.wait_until("Explore Aiden’s features", |a| a.button("Explore Aiden’s features").is_some());
    mac.click_button("Explore Aiden’s features");
    mac.wait_until("Meet your Bots tile", |a| {
        a.all("article").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Meet your Bots.")))
    });
    let expect_bot_computers = std::env::consts::ARCH == "aarch64";
    let has_bot_computers =
        mac.all("article").iter().any(|n| n.name().is_some_and(|name| name.starts_with("Bot computers.")));
    assert_eq!(has_bot_computers, expect_bot_computers);
    if expect_bot_computers {
        let art_key = aiden_feature_onboarding::gallery::art_key("botComputers");
        assert!(mac.h.by_key(&art_key).is_some(), "Bot computers tile art rendered");
        assert!(mac.has_text("Take over"), "Bot computers tile art shows Take over control");
        assert!(
            mac.h.by_key(aiden_feature_onboarding::gallery::BOT_COMPUTERS_ART_POINTER_KEY).is_some(),
            "Bot computers tile art shows the Bot's pointer"
        );
        let tile_key = aiden_feature_onboarding::gallery::tile_key("botComputers");
        mac.h.focus(&tile_key);
        mac.pump();
        let desc_key = aiden_feature_onboarding::gallery::description_key("botComputers");
        assert!(mac.h.by_key(&desc_key).is_some(), "Bot computers tile description visible on focus");
        assert!(mac.has_text_containing(
            "Set it up in Settings → Computers & VMs → Bot computers; nothing downloads until you choose Set up."
        ));
    }
}

/// Rust-only: desktop `OnboardingHost` wires `onboarding_gemini_usage_scope`,
/// `set_gemini_usage_scope`, `google_model_visibility`, `machine::provider_connected`,
/// `repair_connection`, and `SatisfiedStep::Bots` persistence.
#[test]
fn onboarding_host_wires_google_scope_visibility_repair_and_bots_progress() {
    use aiden_feature_onboarding::OnboardingHost as _;
    use aiden_settings_core::onboarding::SatisfiedStep;

    install_memory_keyring_for_test();
    let mut app = AppHarness::launch(Options::default().empty());
    app.wait_until("onboarding panel", |a| a.h.by_key("onboarding-panel").is_some());

    // Profile must be saved before recording onboarding progress.
    app.h.update(|s, _| {
        s.save_profile_name(E2E_PROFILE_NAME).unwrap();
        let snap = s.set_onboarding_progress(SatisfiedStep::Bots, None).unwrap();
        assert_eq!(snap.state.last_satisfied_step, SatisfiedStep::Bots);
        // Subsequent profile-step progress preserves SatisfiedStep::Bots (matching TS setOnboardingProgress).
        let snap2 = s.set_onboarding_progress(SatisfiedStep::Profile, None).unwrap();
        assert_eq!(snap2.state.last_satisfied_step, SatisfiedStep::Bots);
    });

    // Google transcription-only scope gates available_chat_model and opens the Gemini access dialog on connect.
    app.h.update(|s, _| s.set_gemini_usage_scope("transcription_only").unwrap());
    assert_eq!(app.state().onboarding_gemini_usage_scope().as_deref(), Some("transcription_only"));
    assert!(app.state().google_model_visibility().is_some(), "google_model_visibility lent by desktop host");

    let google = aiden_provider_prefs::types::Provider {
        id: "google".to_owned(),
        label: "Google".to_owned(),
        is_builtin: Some(true),
        needs_key: true,
        has_key: true,
        models: vec!["gemini-2.5-pro".to_owned()],
        default_model: Some("gemini-2.5-pro".to_owned()),
        ..Default::default()
    };
    app.h.update(|s, _| {
        s.providers.list.retain(|p| p.id != "google");
        s.providers.list.push(google.clone());
    });
    assert!(app.state().available_chat_model(&google).is_none(), "transcription_only hides Google chat models");

    app.h.update(|s, _| aiden_feature_onboarding::machine::provider_connected(s, &google));
    assert_eq!(
        app.state().onboarding_ui.google_scope_dialog.as_deref(),
        Some("transcription_only"),
        "provider_connected opens the Gemini access dialog when scope is transcription_only"
    );

    app.h.update(|s, _| s.set_gemini_usage_scope("models_and_transcription").unwrap());
    // Changing the scope reads the saved providers again, which never had this fixture.
    app.h.update(|s, _| {
        s.providers.list.retain(|p| p.id != "google");
        s.providers.list.push(google.clone());
    });
    assert_eq!(app.state().available_chat_model(&google).as_deref(), Some("gemini-2.5-pro"));
}

fn open_new_bot_dialog(app: &mut AppHarness) {
    app.click_role("button", "Bots");
    app.wait_until("Bots navigation", |a| a.role("navigation", "Bots").is_some());
    app.click_role("button", "Create");
    app.wait_until("New bot menuitem", |a| a.role("menuitem", "New bot").is_some());
    app.click_role("menuitem", "New bot");
    app.wait_until("New bot dialog", |a| a.role("dialog", "New bot").is_some());
}

/// ts: New bot keeps the typed name after a failed create, then creates it with Full access
#[test]
fn new_bot_keeps_the_typed_name_after_a_failed_create_then_creates_it_with_full_access() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Guided Bot Create E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    app.h.update(|s, _| {
        s.bots_ui.fail_next_create_error = Some("The test storage is unavailable.".to_owned());
    });

    open_new_bot_dialog(&mut app);
    let name_box = app.role("textbox", "Name your Bot").expect("Name your Bot textbox");
    let name_key = name_box.info.key.clone().expect("name textbox key");
    app.fill(&name_key, "Meal Planner");
    app.press("Enter");

    app.wait_until("failed create alert", |a| a.has_text_containing("The test storage is unavailable."));
    assert_eq!(
        app.state().bots_ui.create.create_name.text,
        "Meal Planner",
        "typed name is preserved after failed create"
    );

    // Retry Create: succeeds with Full access and opens the Bot's chat.
    let create_btn = app
        .all("button")
        .into_iter()
        .find(|n| {
            n.name() == Some("Create")
                && n.info.key.as_deref() != Some(aiden_feature_bots::bot_sidebar::CREATE_BUTTON_KEY)
        })
        .and_then(|n| n.info.key.clone())
        .expect("dialog Create button");
    app.click_key(&create_btn);

    app.wait_until("Meal Planner chat opens", |a| {
        a.state().bots_ui.chat_pane.bot_found
            && a.state().bots_ui.chat_pane.bot_name == "Meal Planner"
            && a.role("dialog", "New bot").is_none()
    });
    assert_eq!(app.state().bots_ui.create_calls, 2, "two create attempts recorded");
    assert_eq!(app.state().bots_ui.recorded_creates.len(), 1);
    assert_eq!(app.state().bots_ui.recorded_creates[0].access_mode, "full");
}

/// ts: New bot from just a name, then disable a tool in the Advanced tab
#[test]
fn new_bot_from_just_a_name_then_disable_a_tool_in_the_advanced_tab() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Guided Bot Advanced E2E"));
    app.resize((1280.0, 900.0));
    app.finish_lm_studio_onboarding();

    open_new_bot_dialog(&mut app);
    let name_box = app.role("textbox", "Name your Bot").expect("Name your Bot textbox");
    let name_key = name_box.info.key.clone().expect("name textbox key");
    app.fill(&name_key, "Meal Planner");

    let create_btn = app
        .all("button")
        .into_iter()
        .find(|n| {
            n.name() == Some("Create")
                && n.info.key.as_deref() != Some(aiden_feature_bots::bot_sidebar::CREATE_BUTTON_KEY)
        })
        .and_then(|n| n.info.key.clone())
        .expect("dialog Create button");
    app.click_key(&create_btn);

    app.wait_until("Meal Planner chat opens", |a| {
        a.state().bots_ui.chat_pane.bot_found
            && a.state().bots_ui.chat_pane.bot_name == "Meal Planner"
            && a.role("dialog", "New bot").is_none()
    });
    assert_eq!(app.state().bots_ui.recorded_creates.len(), 1);
    let created = &app.state().bots_ui.recorded_creates[0];
    assert_eq!(created.name, "Meal Planner");
    assert_eq!(created.description, None);
    assert_eq!(created.access_mode, "full");
    assert!(created.provider_id.is_some(), "provider_id recorded on Full access create");
    assert!(created.model_id.is_some(), "model_id recorded on Full access create");

    // Open Meal Planner settings in the side panel.
    app.click_role("button", "Meal Planner settings");
    app.wait_until("Settings tab selected", |a| {
        a.role("tab", "Settings").is_some() && a.state().bots_ui.panel_open && a.state().bots_ui.panel_tab == "settings"
    });
    assert!(
        app.has_text_containing("Everything Aiden can use on this "),
        "Full access description is visible in Bot Settings"
    );

    // Disable "Run commands" in the Advanced tab and save.
    app.click_role("button", "Disable a tool");
    app.wait_until("Disable a tool dialog", |a| a.role("dialog", "Disable a tool").is_some());
    app.click_role("option", "Run commands");
    app.wait_until("Turn on Run commands button", |a| a.button("Turn on Run commands").is_some());
    assert!(app.role("region", "Unsaved changes").is_some(), "Unsaved changes bar appears");

    app.click_role("button", "Save");
    app.wait_until("Saved notice appears and Unsaved changes clears", |a| {
        a.has_text("Saved") && a.role("region", "Unsaved changes").is_none()
    });

    let updates = &app.state().bots_ui.recorded_access_updates;
    assert_eq!(updates.len(), 1, "one access update saved");
    assert_eq!(updates[0].access_mode, "custom");
    assert!(!updates[0].shell_enabled, "Run commands disabled in saved custom access");
    // Everything else stays on: turning a tool off only narrows what the Bot can reach.
    let catalog = app.state().services.bots.runtime.capability_catalog_snapshot().expect("catalog").catalog;
    let whole = catalog
        .file_scopes
        .iter()
        .find(|scope| scope.kind == aiden_bots::capability::shared::BotFileScopeKind::FullMac)
        .expect("the whole computer");
    assert_eq!(updates[0].file_scope_ids, std::slice::from_ref(&whole.id));
    assert!(updates[0].connection_ids.is_empty());
    assert!(updates[0].skill_ids.is_empty());
    let other: Vec<&str> =
        catalog.other_capabilities.iter().filter(|option| option.available).map(|option| option.id.as_str()).collect();
    assert_eq!(updates[0].other_capability_ids, other);
}

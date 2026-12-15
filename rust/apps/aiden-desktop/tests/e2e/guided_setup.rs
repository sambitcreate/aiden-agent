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

/// Rust-only: the tour lists Bot computers only where the host can run them. The TS case
/// (`the feature tour … Bot computers on ${host}`) also checks the tile's drawn art, which is not
/// ported, so it stays excluded in the ledger.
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

    // On macOS Apple silicon (arm64), Bot computers is introduced; on x64 it is left out.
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
        assert!(mac.has_text_containing(
            "Set it up in Settings → Computers & VMs → Bot computers; nothing downloads until you choose Set up."
        ));
    }
}

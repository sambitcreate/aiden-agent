//! port-of: renderer/components/environment-subagents-contract.test.ts
//!
//! Every case is ported. The pure cases are ported 1:1. The cases that grep React source
//! (`environment-panel.tsx`, `chat-pane.tsx`, `subagents-panel.tsx`, ...) for wiring are ported
//! as behaviour in the running app (`app_wiring`, over `aiden_e2e`'s `AppHarness`): each checks what
//! that wiring is for (a non-modal Environment, independent toggles, one Subagents destination,
//! the capability gate, owner-scoped live runs, the saved-detail read and its versioned Retry,
//! Stop, one polite region, chip identity and focus, the selected terminal tab, a chat that
//! finished while closed).
//! Three cases end with a source grep after their behavioural assertions ("authoritative terminal
//! settlement wins over a late Stop rejection", "app update controls require an explicit
//! main-owned runtime capability", "Linux hold setup is distinct from an active desktop
//! binding"); only the behavioural part is ported.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use aiden_protocol::{ChatMessage, ChatRole};
use aiden_shell_core::capabilities::{DISABLED_APP_CAPABILITIES, parse_app_capabilities};
use aiden_shell_core::environment_panel::{
    EnvironmentPanelTab as Tab, EnvironmentSurface, EnvironmentSurfaceAction as Action, EnvironmentSurfaceMode,
    EnvironmentSurfaceState, available_environment_panel_tabs, normalize_environment_panel_tab,
    reduce_environment_surface_state, should_restore_environment_focus, stored_environment_panel_tab,
};
use aiden_shell_core::split::{CompactFocusIntent, SplitState, compact_sidebar_auto_focus_intent};
use aiden_transcript_core::subagent_stop_pending::{
    EMPTY_SUBAGENT_STOP_PENDING_STATE, SubagentStopPendingState, begin_subagent_stop_pending,
    clear_subagent_stop_pending, fail_subagent_stop_pending, replace_subagent_stop_pending_owner,
    visible_subagent_references,
};
use serde_json::json;

fn caps(value: serde_json::Value) -> aiden_shell_core::capabilities::AppCapabilities {
    parse_app_capabilities(Some(&value.into()))
}

/// ts: fresh renderer capabilities fail closed until main explicitly enables features
#[test]
fn fresh_renderer_capabilities_fail_closed_until_main_explicitly_enables_features() {
    assert_eq!(parse_app_capabilities(None), DISABLED_APP_CAPABILITIES);
    assert_eq!(caps(json!({ "subagents": "1", "platform": "plan9" })), DISABLED_APP_CAPABILITIES);
    let linux = caps(json!({ "subagents": true, "platform": "linux" }));
    assert_eq!(
        linux,
        aiden_shell_core::capabilities::AppCapabilities {
            platform: caps(json!({ "platform": "linux" })).platform,
            subagents: true,
            gemini_live: false,
            devices: false,
            ..DISABLED_APP_CAPABILITIES
        }
    );
    assert_ne!(linux.platform, DISABLED_APP_CAPABILITIES.platform);
    assert!(caps(json!({ "bots": true })).bots);
    assert!(caps(json!({ "geminiLive": true })).gemini_live);
    assert!(caps(json!({ "devices": true })).devices);
    assert!(!caps(json!({ "devices": "true" })).devices);
    assert_eq!(
        available_environment_panel_tabs(false, false),
        [Tab::Review, Tab::Files, Tab::Browser, Tab::NewTab, Tab::Context, Tab::Terminal, Tab::Artifacts]
    );
    assert_eq!(
        available_environment_panel_tabs(true, false),
        [
            Tab::Review,
            Tab::Subagents,
            Tab::Files,
            Tab::Browser,
            Tab::NewTab,
            Tab::Context,
            Tab::Terminal,
            Tab::Artifacts
        ]
    );
}

/// ts: a disabled renderer presents a stored Subagents destination as Review without erasing it
#[test]
fn a_disabled_renderer_presents_a_stored_subagents_destination_as_review_without_erasing_it() {
    let values: RefCell<HashMap<String, String>> =
        RefCell::new(HashMap::from([("tab".to_owned(), "subagents".to_owned())]));
    let get_item = |key: &str| values.borrow().get(key).cloned();

    assert_eq!(stored_environment_panel_tab(&get_item, "tab", false, false), Tab::Review);
    assert_eq!(values.borrow().get("tab").map(String::as_str), Some("subagents"));
    assert_eq!(normalize_environment_panel_tab(Tab::Subagents, false, false, Tab::Review), Tab::Review);
    assert_eq!(normalize_environment_panel_tab(Tab::Subagents, true, false, Tab::Review), Tab::Subagents);
}

/// ts: Environment exposes explicit non-modal surface states
#[test]
fn environment_exposes_explicit_non_modal_surface_states() {
    let modes: Vec<&str> = EnvironmentSurfaceMode::ALL.iter().map(|m| m.id()).collect();
    assert_eq!(modes, ["closed", "tools-pinned", "tools-floating"]);
}

/// ts: Environment restores its trigger only while focus remains in the closing surface
#[test]
fn environment_restores_its_trigger_only_while_focus_remains_in_the_closing_surface() {
    let inside = |_selector: &str| true;
    let outside = |_selector: &str| false;
    assert!(should_restore_environment_focus(Some(&inside), EnvironmentSurface::QuickView));
    assert!(!should_restore_environment_focus(Some(&outside), EnvironmentSurface::Tools));
    assert!(!should_restore_environment_focus(None, EnvironmentSurface::Tools));
}

/// ts: Quick View and Environment reduce as independent surfaces
#[test]
fn quick_view_and_environment_reduce_as_independent_surfaces() {
    let closed = EnvironmentSurfaceState {
        navigation_owner: None,
        quick_view_open: false,
        tools_open: false,
        tools_tab: Tab::Review,
        open_tabs: None,
        front_surface: None,
    };
    let quick = reduce_environment_surface_state(&closed, &Action::ToggleQuickView);
    assert_eq!(
        quick,
        EnvironmentSurfaceState {
            quick_view_open: true,
            front_surface: Some(EnvironmentSurface::QuickView),
            ..closed.clone()
        }
    );

    let both = reduce_environment_surface_state(&quick, &Action::ShowTools { tab: Some(Tab::Files) });
    assert_eq!(
        both,
        EnvironmentSurfaceState {
            navigation_owner: None,
            quick_view_open: true,
            tools_open: true,
            tools_tab: Tab::Files,
            open_tabs: Some(vec![Tab::Review, Tab::Files]),
            front_surface: Some(EnvironmentSurface::Tools),
        }
    );

    assert_eq!(
        reduce_environment_surface_state(&both, &Action::CloseTools),
        EnvironmentSurfaceState {
            navigation_owner: None,
            quick_view_open: true,
            tools_open: false,
            tools_tab: Tab::Files,
            open_tabs: Some(vec![Tab::Review, Tab::Files]),
            front_surface: Some(EnvironmentSurface::QuickView),
        }
    );
    assert_eq!(
        reduce_environment_surface_state(&both, &Action::CloseQuickView),
        EnvironmentSurfaceState {
            navigation_owner: None,
            quick_view_open: false,
            tools_open: true,
            tools_tab: Tab::Files,
            open_tabs: Some(vec![Tab::Review, Tab::Files]),
            front_surface: Some(EnvironmentSurface::Tools),
        }
    );

    let tools_then_quick = reduce_environment_surface_state(
        &reduce_environment_surface_state(&closed, &Action::ToggleTools { tab: Tab::Review }),
        &Action::ToggleQuickView,
    );
    assert_eq!(
        tools_then_quick,
        EnvironmentSurfaceState {
            navigation_owner: None,
            quick_view_open: true,
            tools_open: true,
            tools_tab: Tab::Review,
            open_tabs: Some(vec![Tab::Review]),
            front_surface: Some(EnvironmentSurface::QuickView),
        }
    );
}

/// ts: ordinary compact sidebar opens still auto-focus their first control
#[test]
fn ordinary_compact_sidebar_opens_still_auto_focus_their_first_control() {
    // `{ compact: true, expanded: false, contentModalOpen: false }`: a narrow window, sheet closed.
    let collapsed = SplitState::new(true, 260.0, 600.0);
    let mut opened = collapsed;
    opened.collapsed = false;
    assert!(collapsed.compact() && !collapsed.content_modal_open);

    assert_eq!(compact_sidebar_auto_focus_intent(&collapsed, &opened), Some(CompactFocusIntent::FirstControl));
    assert_eq!(compact_sidebar_auto_focus_intent(&opened, &opened), None);
}

fn assistant_with_subagents() -> ChatMessage {
    serde_json::from_value(json!({
        "id": "assistant-1",
        "role": "assistant",
        "content": "Saved response",
        "createdAt": 1,
        "subagents": {
            "version": 1,
            "generationId": "generation-1",
            "runIds": ["run-1"],
            "items": [{ "runId": "run-1", "label": "Saved reviewer", "role": "reviewer", "state": "completed" }],
            "total": 1, "completed": 1, "failed": 0, "timedOut": 0, "interrupted": 0,
        },
    }))
    .unwrap()
}

/// ts: archived subagent references remain stored but are invisible while disabled
#[test]
fn archived_subagent_references_remain_stored_but_are_invisible_while_disabled() {
    let messages = vec![assistant_with_subagents()];
    assert_eq!(messages[0].role, ChatRole::Assistant);

    assert_eq!(visible_subagent_references(&messages, false), []);
    assert_eq!(serde_json::to_value(&messages[0].extra["subagents"]).unwrap()["runIds"][0].as_str(), Some("run-1"));
    assert_eq!(visible_subagent_references(&messages, true).len(), 1);
}

fn state(owner: &str, run_ids: &[&str], errors: &[(&str, &str)]) -> SubagentStopPendingState {
    SubagentStopPendingState {
        owner_key: Some(owner.to_owned()),
        run_ids: run_ids.iter().map(|r| (*r).to_owned()).collect(),
        errors: errors.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(),
    }
}

fn set(ids: &[&str]) -> BTreeSet<String> {
    ids.iter().map(|r| (*r).to_owned()).collect()
}

/// ts: stop-pending operations are owner-scoped, duplicate-safe, and explicitly settled
#[test]
fn stop_pending_operations_are_owner_scoped_duplicate_safe_and_explicitly_settled() {
    let owner_one = json!(["chat-one", "workspace-one"]).to_string();
    let owner_two = json!(["chat-two", "workspace-two"]).to_string();
    let begun = begin_subagent_stop_pending(&EMPTY_SUBAGENT_STOP_PENDING_STATE, &owner_one, "run-one");
    assert!(begun.accepted);
    assert_eq!(begun.state, state(&owner_one, &["run-one"], &[]));

    let duplicate = begin_subagent_stop_pending(&begun.state, &owner_one, "run-one");
    assert!(!duplicate.accepted);
    assert_eq!(duplicate.state, begun.state);

    let selection_independent = begin_subagent_stop_pending(&begun.state, &owner_one, "run-two");
    assert_eq!(selection_independent.state.run_ids, ["run-one", "run-two"]);
    let terminal_settled = clear_subagent_stop_pending(&selection_independent.state, &owner_one, &set(&["run-one"]));
    assert_eq!(terminal_settled.run_ids, ["run-two"]);
    let error_settled = clear_subagent_stop_pending(&terminal_settled, &owner_one, &set(&["run-two"]));
    assert!(error_settled.run_ids.is_empty());

    let retryable_failure = fail_subagent_stop_pending(
        &begin_subagent_stop_pending(&error_settled, &owner_one, "run-two").state,
        &owner_one,
        "run-two",
        "Stop unavailable",
    );
    assert!(retryable_failure.accepted);
    assert_eq!(retryable_failure.state.errors, BTreeMap::from([("run-two".to_owned(), "Stop unavailable".to_owned())]));
    assert_eq!(
        begin_subagent_stop_pending(&retryable_failure.state, &owner_one, "run-two").state.errors,
        BTreeMap::new()
    );

    assert_eq!(
        replace_subagent_stop_pending_owner(&selection_independent.state, Some(&owner_two)),
        state(&owner_two, &[], &[])
    );
}

/// ts: authoritative terminal settlement wins over a late Stop rejection
#[test]
fn authoritative_terminal_settlement_wins_over_a_late_stop_rejection() {
    let owner = json!(["chat-one", "workspace-one"]).to_string();
    let mut current = begin_subagent_stop_pending(&EMPTY_SUBAGENT_STOP_PENDING_STATE, &owner, "run-one").state;

    // The terminal snapshot settles first; the transport rejection arrives late.
    current = clear_subagent_stop_pending(&current, &owner, &set(&["run-one"]));
    let failure = fail_subagent_stop_pending(&current, &owner, "run-one", "late transport rejection");
    current = failure.state;

    assert!(!failure.accepted);
    assert_eq!(current, state(&owner, &[], &[]));
}

/// ts: dictation settings match host support even with a saved hold preference
#[test]
fn dictation_settings_match_host_support_even_with_a_saved_hold_preference() {
    use aiden_voice::preferences::{DictationActivationMode, resolve_dictation_activation_mode};
    assert!(!caps(json!({ "platform": "linux", "dictationHoldToTalk": false })).dictation_hold_to_talk);
    assert!(caps(json!({ "platform": "darwin", "dictationHoldToTalk": true })).dictation_hold_to_talk);
    assert!(!caps(json!({ "dictationHoldToTalk": "true" })).dictation_hold_to_talk);
    // A saved hold or hybrid preference shows (and behaves) as toggle on a host that cannot
    // report key releases; the Settings radio reads this value.
    for (raw, mode) in [("hold", DictationActivationMode::Hold), ("hybrid", DictationActivationMode::Hybrid)] {
        let saved: aiden_json::Value = json!({ "dictationHoldToTalk": true, "dictationActivationMode": raw }).into();
        let saved = saved.as_object().unwrap();
        assert_eq!(resolve_dictation_activation_mode(saved, false), DictationActivationMode::Toggle);
        assert_eq!(resolve_dictation_activation_mode(saved, true), mode);
    }
}

/// ts: Linux main capabilities enable existing Bot surfaces without enabling Apple integrations
#[test]
fn linux_main_capabilities_enable_existing_bot_surfaces_without_enabling_apple_integrations() {
    let host = serde_json::to_value(aiden_profile::capabilities::host_platform_capabilities("linux", "x64")).unwrap();
    let capabilities = parse_app_capabilities(Some(&host.into()));
    assert!(capabilities.bots);
    assert!(!capabilities.computer_use);
    assert!(!capabilities.dictation_hold_to_talk);
    assert!(!capabilities.apple_foundation_models);
}

/// ts: app update controls require an explicit main-owned runtime capability
#[test]
fn app_update_controls_require_an_explicit_main_owned_runtime_capability() {
    assert!(!caps(json!({ "platform": "linux" })).app_updates);
    assert!(!caps(json!({ "platform": "linux", "appUpdates": "true" })).app_updates);
    assert!(caps(json!({ "platform": "linux", "appUpdates": true })).app_updates);
}

/// ts: Linux hold setup is distinct from an active desktop binding
#[test]
fn linux_hold_setup_is_distinct_from_an_active_desktop_binding() {
    let setup = caps(json!({ "platform": "linux", "dictationHoldSetup": true, "dictationHoldToTalk": false }));
    assert!(setup.dictation_hold_setup);
    assert!(!setup.dictation_hold_to_talk);
    assert!(!caps(json!({ "dictationHoldSetup": "true", "dictationHoldTrigger": 7 })).dictation_hold_setup);
    assert_eq!(caps(json!({ "dictationHoldTrigger": 7 })).dictation_hold_trigger, None);
    assert_eq!(
        caps(json!({ "dictationHoldTrigger": "Desktop shortcut" })).dictation_hold_trigger.as_deref(),
        Some("Desktop shortcut")
    );
}

// ── Wiring cases, as behaviour in the running app ──
//
// The TS cases below grep React source for wiring; these drive the desktop app instead and
// check what that wiring is for.

mod app_wiring {
    use aiden_desktop::environment_ui::ENVIRONMENT_PANEL_KEY;
    use aiden_desktop::quick_view::QUICK_VIEW_PANEL_KEY;
    use aiden_desktop::subagent_detail_reads::SavedDetailAnswer;
    use aiden_desktop::subagents_ui::ENVIRONMENT_SUBAGENTS_PANEL_KEY;
    use aiden_desktop::terminal::{TERMINAL_DRAWER_KEY, TERMINAL_NEW_TAB_KEY, TERMINAL_TOGGLE_KEY};
    use aiden_desktop::view::COMPOSER_INPUT_KEY;
    use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
    use aiden_fake_provider::StreamedReplyController;
    use aiden_feature_subagents::announcer::SUBAGENT_LIVE_ANNOUNCER_KEY;
    use aiden_shell::top_bar::{ENVIRONMENT_TOGGLE_KEY, QUICK_VIEW_TOGGLE_KEY};

    fn launched(options: Options) -> AppHarness {
        let mut app = AppHarness::launch(options.with_workspace("Aiden E2E workspace"));
        app.finish_lm_studio_onboarding();
        app
    }

    fn toggle(app: &mut AppHarness, key: &str) {
        let node = app.h.by_key(key).unwrap_or_else(|| panic!("{key} toolbar button"));
        app.h.click_node(&node);
        app.pump();
    }

    fn environment_open(app: &AppHarness) -> bool {
        app.role("complementary", "Environment work surface").is_some()
    }

    fn quick_view_open(app: &AppHarness) -> bool {
        app.h.by_key(QUICK_VIEW_PANEL_KEY).is_some()
    }

    fn environment_tabs(app: &AppHarness) -> Vec<String> {
        let Some(panel) = app.role("complementary", "Environment work surface") else { return Vec::new() };
        app.within(&panel.info.path, "tab").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
    }

    /// ts: floating Environment remains non-modal across every app-level interaction seam
    #[test]
    fn floating_environment_remains_non_modal_across_every_app_level_interaction_seam() {
        let mut app = launched(Options::default());
        toggle(&mut app, ENVIRONMENT_TOGGLE_KEY);
        assert!(environment_open(&app));
        // No modal surface, backdrop or dialog takes the app while it is open.
        assert!(app.all("dialog").is_empty(), "the Environment is not a dialog");
        let new_agent = app.button("New Agent").expect("sidebar stays present");
        assert!(app.h.hittable(&new_agent), "the sidebar stays interactive beside the Environment");
        // The chat keeps its composer: typing still reaches it.
        app.h.focus(COMPOSER_INPUT_KEY);
        app.type_text("still typing");
        app.pump();
        assert!(app.has_text_containing("still typing"), "the composer takes input while the Environment is open");
        assert!(environment_open(&app), "typing in the chat leaves the Environment open");
    }

    /// ts: Environment and Quick View have independent toolbar and command routes
    #[test]
    fn environment_and_quick_view_have_independent_toolbar_and_command_routes() {
        let mut app = launched(Options::default());
        assert!(app.button("Show Environment").is_some());
        assert!(app.button("Show Quick View").is_some());
        assert!(!environment_open(&app) && !quick_view_open(&app));

        toggle(&mut app, QUICK_VIEW_TOGGLE_KEY);
        assert!(quick_view_open(&app), "the Quick View toggle opens Quick View");
        assert!(!environment_open(&app), "the Quick View toggle does not open the Environment");

        toggle(&mut app, QUICK_VIEW_TOGGLE_KEY);
        assert!(!quick_view_open(&app));
        toggle(&mut app, ENVIRONMENT_TOGGLE_KEY);
        assert!(environment_open(&app), "the Environment toggle opens the Environment");
        assert!(!quick_view_open(&app), "the Environment toggle does not open Quick View");
        assert!(app.h.by_key(ENVIRONMENT_PANEL_KEY).is_some());
    }

    /// ts: the Environment work surface owns one mounted Subagents destination
    #[test]
    fn the_environment_work_surface_owns_one_mounted_subagents_destination() {
        let mut app = launched(Options::default());
        // Subagents reuses the Environment entry: no toolbar toggle of its own.
        assert!(
            app.all("button").iter().all(|b| !b.name().is_some_and(|n| n.contains("Subagents"))),
            "no separate Subagents toolbar toggle"
        );
        toggle(&mut app, ENVIRONMENT_TOGGLE_KEY);
        assert_eq!(
            app.h.elements().iter().filter(|e| e.key.as_deref() == Some(ENVIRONMENT_SUBAGENTS_PANEL_KEY)).count(),
            1,
            "exactly one mounted Subagents destination"
        );
    }

    /// ts: main-derived capabilities gate every renderer entry and repair disabled navigation
    #[test]
    fn main_derived_capabilities_gate_every_renderer_entry_and_repair_disabled_navigation() {
        let mut off = launched(Options::default().with_env("AIDEN_SUBAGENTS_ENABLED", "0"));
        toggle(&mut off, ENVIRONMENT_TOGGLE_KEY);
        assert!(environment_open(&off));
        assert!(off.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_none(), "a disabled build mounts no Subagents panel");
        assert!(!environment_tabs(&off).iter().any(|t| t == "Subagents"));

        let mut on = launched(Options::default());
        toggle(&mut on, ENVIRONMENT_TOGGLE_KEY);
        assert!(on.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some(), "an enabled build mounts the Subagents panel");
    }

    /// ts: live snapshots are owner-checked, revisioned, and released across route transitions
    #[test]
    fn live_snapshots_are_owner_checked_revisioned_and_released_across_route_transitions() {
        let mut app = launched(Options::default());
        let child = app.provider.enqueue_streamed_reply("Contract live child task").expect("enqueue child");
        let prompt = "Contract: run one scout in this chat.";
        let _scenario = app
            .provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: aiden_json::json!({
                        "execution": "foreground",
                        "tasks": [{ "role": "scout", "label": "Chat A scout", "task": "Contract live child task" }]
                    })
                    .as_object()
                    .expect("object")
                    .clone(),
                }],
                final_text: "Chat A scout finished.".to_owned(),
            })
            .expect("enqueue scenario");
        app.send_with_button(prompt);
        child.push("Working in chat A.");
        app.wait_until("chat A's live helper row", |a| a.starting_with("button", "Open Chat A scout").is_some());

        // A new chat owns its own (empty) subagent state: chat A's live run is not shown there.
        app.click_button("New Agent");
        app.pump();
        app.wait_until("new chat open", |a| !a.has_text_containing("Working in chat A."));
        toggle(&mut app, ENVIRONMENT_TOGGLE_KEY);
        assert!(app.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
        assert!(app.starting_with("button", "Open Chat A scout").is_none());
        assert!(!app.has_text_containing("Chat A scout"), "chat A's run is released from the new chat's panel");
        child.finish(false);
    }

    // ── Shared helpers for the running-app cases below ──

    fn a11y_nodes(app: &AppHarness) -> Vec<serde_json::Value> {
        fn walk(v: &serde_json::Value, out: &mut Vec<serde_json::Value>) {
            let mut node = v.clone();
            if let Some(obj) = node.as_object_mut() {
                obj.remove("children");
            }
            out.push(node);
            for child in v.get("children").and_then(serde_json::Value::as_array).into_iter().flatten() {
                walk(child, out);
            }
        }
        let mut out = Vec::new();
        walk(&app.h.a11y(), &mut out);
        out
    }

    fn has_state(node: &serde_json::Value, state: &str) -> bool {
        node.get("states").and_then(serde_json::Value::as_array).is_some_and(|s| s.iter().any(|v| v == state))
    }

    fn key_of(node: &serde_json::Value) -> &str {
        node.get("key").and_then(serde_json::Value::as_str).unwrap_or("")
    }

    /// The polite live regions of the composed Subagents UI (the announcer, the Subagents panel and
    /// the transcript's subagent chips), except `CopyButton`'s own status (a separate component).
    fn polite_regions(app: &AppHarness) -> Vec<String> {
        let elements = app.h.elements();
        let in_subagents_ui = |key: &str| {
            key.ends_with(SUBAGENT_LIVE_ANNOUNCER_KEY)
                || elements.iter().any(|e| {
                    e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
                        && (e.path.contains(ENVIRONMENT_SUBAGENTS_PANEL_KEY) || e.path.contains("subagent-group:"))
                })
        };
        a11y_nodes(app)
            .iter()
            .filter(|n| has_state(n, "live-polite"))
            .map(|n| key_of(n).to_owned())
            .filter(|k| !k.ends_with("-announcement") && in_subagents_ui(k))
            .collect()
    }

    fn announcement(app: &AppHarness) -> String {
        app.h.by_key(SUBAGENT_LIVE_ANNOUNCER_KEY).and_then(|n| n.info.label.clone()).unwrap_or_default()
    }

    /// Sends `prompt`, whose turn runs one foreground scout `label` on `task`; the scout's reply
    /// is held until the caller finishes it.
    fn start_scout(
        app: &mut AppHarness,
        prompt: &str,
        label: &str,
        task: &str,
        final_text: &str,
    ) -> StreamedReplyController {
        let child = app.provider.enqueue_streamed_reply(task).expect("enqueue held scout");
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: aiden_json::json!({
                        "execution": "foreground",
                        "tasks": [{ "role": "scout", "label": label, "task": task }]
                    })
                    .as_object()
                    .expect("object")
                    .clone(),
                }],
                final_text: final_text.to_owned(),
            })
            .expect("enqueue scout scenario");
        app.send_with_button(prompt);
        app.wait_until("the scout's live chip", |a| a.starting_with("button", &format!("Open {label}")).is_some());
        child
    }

    fn chip_key(app: &AppHarness, label: &str) -> Option<String> {
        app.starting_with("button", &format!("Open {label}")).and_then(|n| n.info.key.clone())
    }

    fn run_id_of(chip_key: &str) -> &str {
        chip_key.rsplit("subagent-chip:").next().unwrap_or("")
    }

    /// A scout that finished and was saved, seen from a fresh launch of the same profile with
    /// its chat open and its saved run selected in the Subagents panel.
    fn saved_scout_selected(label: &str) -> AppHarness {
        let mut app = launched(Options::default());
        let child = start_scout(
            &mut app,
            &format!("Contract: run the {label}."),
            label,
            &format!("Contract task for {label}"),
            &format!("{label} finished."),
        );
        child.push("The saved scout report.");
        child.finish(false);
        app.wait_until("the parent turn settled", |a| a.has_text_containing(&format!("{label} finished.")));
        let mut app = app.relaunch();
        if app.starting_with("button", &format!("Open {label}")).is_none() {
            app.wait_until("saved chat listed", |a| a.button("Deterministic E2E response received").is_some());
            app.click_button("Deterministic E2E response received");
        }
        app.click_starting("button", &format!("Open {label}"));
        app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
        app.wait_until("the saved detail read settled", |a| {
            let reads = &a.state().subagents_ui.detail_reads;
            reads.current_request().is_some() && !reads.loading
        });
        app
    }

    /// Delivers `result` as the answer to the read in flight, as a mocked `subagentsApi.get`.
    fn answer_saved_read(
        app: &mut AppHarness,
        result: Result<Option<aiden_subagents::wire::SubagentHistoryDetailWithTranscriptV1>, String>,
    ) {
        app.h.update(move |s, _| {
            let request = s.subagents_ui.detail_reads.current_request().cloned().expect("a saved-detail read");
            aiden_desktop::subagent_detail_reads::answer(s, SavedDetailAnswer { request, baseline: None, result });
        });
        app.pump();
    }

    /// ts: the active terminal relies on its selected tab instead of outlining the viewport
    #[test]
    fn the_active_terminal_relies_on_its_selected_tab_instead_of_outlining_the_viewport() {
        let mut app = launched(Options::default());
        app.click_key(TERMINAL_TOGGLE_KEY);
        app.wait_until("the terminal drawer", |a| a.h.by_key(TERMINAL_DRAWER_KEY).is_some());
        app.click_key(TERMINAL_NEW_TAB_KEY);
        app.wait_until("a second terminal tab", |a| a.has_text("Terminal 2"));
        let tabs = |app: &AppHarness| -> Vec<(String, Option<String>)> {
            a11y_nodes(app)
                .iter()
                .filter(|n| key_of(n).contains("terminal-tab-btn-"))
                .map(|n| {
                    let name = n.get("name").and_then(serde_json::Value::as_str).unwrap_or("").to_owned();
                    (name, n.get("current").and_then(serde_json::Value::as_str).map(str::to_owned))
                })
                .collect()
        };
        let current: Vec<_> = tabs(&app).into_iter().filter(|(_, c)| c.is_some()).collect();
        assert_eq!(current.len(), 1, "exactly one tab is current: {:?}", tabs(&app));
        assert!(current[0].0.starts_with("Terminal 2") && current[0].1.as_deref() == Some("page"));
        // Selecting the other tab moves `aria-current="page"` with it.
        app.click_starting("button", "Terminal 1");
        let current: Vec<_> = tabs(&app).into_iter().filter(|(_, c)| c.is_some()).collect();
        assert_eq!(current.len(), 1);
        assert!(current[0].0.starts_with("Terminal 1"), "{current:?}");
        // The viewport itself carries no outline.
        for pane in
            app.h.elements().into_iter().filter(|e| e.key.as_deref().is_some_and(|k| k.contains("terminal-pane-")))
        {
            assert!(pane.border_color.is_none(), "terminal pane {:?} is outlined", pane.key);
        }
    }

    /// ts: saved detail failures expose a versioned retry path
    #[test]
    fn saved_detail_failures_expose_a_versioned_retry_path() {
        let mut app = saved_scout_selected("Retry scout");
        let first = app.state().subagents_ui.detail_reads.version;
        answer_saved_read(&mut app, Err("saved detail read failed".to_owned()));
        // The saved run shows its helper chat (a saved conversation) or `SubagentDetail`; both
        // carry the refresh failure with a retry.
        let retry = |a: &AppHarness| {
            a.h.elements().into_iter().find(|e| {
                e.key.as_deref().is_some_and(|k| {
                    k.contains("subagent-detail-retry-refresh-") || k.contains("subagent-helper-refresh-retry-")
                })
            })
        };
        app.wait_until("the refresh failure with a retry", |a| retry(a).is_some());
        assert!(
            app.has_text_containing("Showing the last available activity")
                || app.has_text_containing("Couldn't load the latest steps")
        );
        let key = retry(&app).and_then(|e| e.key).expect("retry key");
        app.click_key(&key);
        // Retry bumps the request version, which starts a fresh read and clears the failure.
        assert_eq!(app.state().subagents_ui.detail_reads.version, first + 1);
        app.wait_until("the retried read settled", |a| !a.state().subagents_ui.detail_reads.loading);
        assert!(app.state().subagents_ui.detail_reads.error.is_none());
        app.wait_until("a successful retry removes the failure", |a| retry(a).is_none());
    }

    /// ts: production V2 detail wires Stop without advertising unavailable retry
    #[test]
    fn production_v2_detail_wires_stop_without_advertising_unavailable_retry() {
        let mut app = launched(Options::default());
        let child = start_scout(
            &mut app,
            "Contract: run the stop scout.",
            "Stop scout",
            "Contract stop scout task",
            "Stop scout done.",
        );
        child.push("Working on it.");
        app.click_starting("button", "Open Stop scout");
        app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
        let stop = |a: &AppHarness| {
            ["Stop Stop scout", "Stop subagent Stop scout", "Stop subtree Stop scout"]
                .into_iter()
                .find(|name| a.button(name).is_some())
        };
        app.wait_until("the detail's Stop", |a| stop(a).is_some());
        assert!(app.starting_with("button", "Retry").is_none(), "a live run advertises no retry");
        assert!(app.button("Run again").is_none());
        // The first view's "Stop subtree" gives way to the helper chat's "Stop" once the run's details are read. A press
        // on the way from one to the other hits neither, so the person's press waits for the view that stays.
        app.wait_until("the details' Stop", |a| a.button("Stop Stop scout").is_some());
        app.click_button("Stop Stop scout");
        // The Stop goes through `subagentsApi.stop` with a pending state that disables the control.
        app.wait_until("the run stops", |a| stop(a).is_none());
        if let Some(stopping) = app.starting_with("button", "Stopping Stop scout") {
            assert!(app.is_disabled("button", stopping.name().unwrap_or_default()), "Stopping… is disabled");
        }
        app.wait_until("the stopped run settles", |a| {
            a.state().open_chat_subagent_views().iter().any(|v| v.label == "Stop scout" && v.terminal)
        });
        assert!(stop(&app).is_none(), "a stopped run offers no Stop");
        child.finish(false);
    }

    /// ts: only a persisted selection starts a saved-detail read and null preserves an error
    #[test]
    fn only_a_persisted_selection_starts_a_saved_detail_read_and_null_preserves_an_error() {
        // A live selection starts no read.
        let mut app = launched(Options::default());
        let child = start_scout(
            &mut app,
            "Contract: run the live scout.",
            "Live scout",
            "Contract live scout task",
            "Live scout done.",
        );
        child.push("Still working.");
        app.click_starting("button", "Open Live scout");
        app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
        for _ in 0..5 {
            app.pump();
        }
        assert!(
            app.state().subagents_ui.detail_reads.current_request().is_none(),
            "a live run is not read from history"
        );
        assert!(!app.state().subagents_ui.detail_reads.loading);
        child.finish(false);
        drop(app);

        // A persisted selection does read, and an answer with no saved detail keeps the error.
        let mut app = saved_scout_selected("Null scout");
        let request = app.state().subagents_ui.detail_reads.current_request().cloned().expect("a saved-detail read");
        assert!(app.state().subagents_ui.detail_reads.error.is_none());
        answer_saved_read(&mut app, Ok(None));
        assert_eq!(
            app.state().subagents_ui.detail_reads.error.as_deref(),
            Some(aiden_desktop::subagent_detail_reads::SUBAGENT_DETAIL_REFRESH_ERROR)
        );
        assert!(app.state().subagents_ui.detail_reads.current_request().is_some_and(|r| r.same(&request)));
    }

    /// ts: subagent context commits synchronously through one ref-backed authority
    #[test]
    fn subagent_context_commits_synchronously_through_one_ref_backed_authority() {
        let mut app = saved_scout_selected("Commit scout");
        // The read's commit is visible to the very next reader, inside the same update.
        let seen = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = seen.clone();
        app.h.update(move |s, _| {
            let views = aiden_desktop::subagent_detail_reads::panel_subagent_views(s);
            let view = views.iter().find(|v| v.label == "Commit scout").expect("saved run");
            let generation = view.generation_id.clone();
            let loaded = s.subagents_ui.detail_reads.loaded.iter().any(|v| {
                let f = aiden_transcript_core::subagent_view::snapshot_fields(v.snapshot());
                f.run_id == view.run_id && f.generation_id == generation
            });
            flag.set(loaded && view.snapshot.is_some());
        });
        assert!(seen.get(), "the loaded snapshot is the panel's view without another frame");
        // Effects belong to the displayed revision only.
        let state = app.state();
        let views = aiden_desktop::subagent_detail_reads::panel_subagent_views(state);
        let view = views.iter().find(|v| v.label == "Commit scout").expect("saved run").clone();
        let shown = aiden_desktop::subagent_detail_reads::effects_for(state, &view).len();
        let mut stale = view.clone();
        stale.generation_id = format!("{}-other", stale.generation_id);
        assert!(aiden_desktop::subagent_detail_reads::effects_for(state, &stale).is_empty());
        assert_eq!(aiden_desktop::subagent_detail_reads::effects_for(state, &view).len(), shown);
    }

    /// ts: persisted and live chips share one transcript integration path
    #[test]
    fn persisted_and_live_chips_share_one_transcript_integration_path() {
        let mut app = launched(Options::default());
        let child = start_scout(
            &mut app,
            "Contract: run the chip scout.",
            "Chip scout",
            "Contract chip scout task",
            "Chip scout done.",
        );
        let live = chip_key(&app, "Chip scout").expect("live chip");
        let run_id = run_id_of(&live).to_owned();
        assert!(polite_regions(&app).iter().all(|k| !k.contains("subagent-chip")), "chips announce nothing themselves");
        child.push("Report.");
        child.finish(false);
        app.wait_until("the parent turn settled", |a| a.has_text_containing("Chip scout done."));
        let persisted = chip_key(&app, "Chip scout").expect("persisted chip");
        assert_eq!(run_id_of(&persisted), run_id, "the persisted chip is the same run's chip");
        let mut app = app.relaunch();
        if app.starting_with("button", "Open Chip scout").is_none() {
            app.wait_until("saved chat listed", |a| a.button("Deterministic E2E response received").is_some());
            app.click_button("Deterministic E2E response received");
        }
        app.wait_until("the saved chip", |a| chip_key(a, "Chip scout").is_some());
        assert_eq!(run_id_of(&chip_key(&app, "Chip scout").expect("saved chip")), run_id);
        // Both open the same run in the Subagents panel.
        app.click_starting("button", "Open Chip scout");
        app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
        assert_eq!(app.state().subagents_ui.selected_run_id.as_deref(), Some(run_id.as_str()));
        assert!(polite_regions(&app).iter().all(|k| !k.contains("subagent-chip")));
    }

    /// ts: the composed Subagents UI routes activity and detail lifecycle through one polite region
    #[test]
    fn the_composed_subagents_ui_routes_activity_and_detail_lifecycle_through_one_polite_region() {
        let mut app = launched(Options::default());
        let child = start_scout(
            &mut app,
            "Contract: run the voice scout.",
            "Voice scout",
            "Contract voice scout task",
            "Voice scout done.",
        );
        child.push("Reading the notes.");
        app.wait_until("the live summary is announced", |a| announcement(a).contains("Voice scout"));
        // The chip opens the Environment, which then floats over the chat at this width.
        app.click_starting("button", "Open Voice scout");
        app.wait_until("Subagents panel visible", |a| a.h.by_key(ENVIRONMENT_SUBAGENTS_PANEL_KEY).is_some());
        let regions = polite_regions(&app);
        assert_eq!(regions.len(), 1, "one polite region for the Subagents UI: {regions:?}");
        assert!(regions[0].ends_with(SUBAGENT_LIVE_ANNOUNCER_KEY));
        child.finish(false);
        app.wait_until("the parent turn settled", |a| a.has_text_containing("Voice scout done."));
        drop(child);

        // A saved run's detail lifecycle speaks through the same region: its refresh fails, then
        // Retry loads it again.
        let mut app = saved_scout_selected("Saved voice scout");
        answer_saved_read(&mut app, Err("saved detail read failed".to_owned()));
        app.wait_until("the refresh failure is announced", |a| {
            announcement(a).starts_with("Could not refresh saved activity for Saved voice scout.")
        });
        let regions = polite_regions(&app);
        assert_eq!(regions.len(), 1, "{regions:?}");
    }

    /// ts: the shell reconciles lifecycle-detached terminal chats without per-stream listeners
    #[test]
    fn the_shell_reconciles_lifecycle_detached_terminal_chats_without_per_stream_listeners() {
        let mut app = launched(Options::default());
        let prompt = "Contract: a reply that finishes while its chat is closed.";
        let reply = app.provider.enqueue_streamed_reply(prompt).expect("enqueue held reply");
        app.send_with_button(prompt);
        reply.push("First half, ");
        app.wait_until("the reply streams", |a| a.has_text_containing("First half,"));
        // Leave the chat while it streams; it finishes detached.
        app.click_button("New Agent");
        app.wait_until("the new chat", |a| !a.has_text_containing("First half,"));
        reply.push("second half.");
        reply.finish(false);
        for _ in 0..20 {
            app.pump();
        }
        app.wait_until("the chat listed", |a| {
            a.starting_with("button", "Deterministic E2E response received").is_some()
        });
        app.click_starting("button", "Deterministic E2E response received");
        app.wait_until("the reconciled terminal reply", |a| a.has_text_containing("First half, second half."));
        assert!(app.button("Stop generating").is_none(), "the reopened chat is settled, not streaming");
    }

    /// ts: chip focus survives live-to-persisted replacement by run identity
    #[test]
    fn chip_focus_survives_live_to_persisted_replacement_by_run_identity() {
        let mut app = launched(Options::default());
        let child = start_scout(
            &mut app,
            "Contract: run the focus scout.",
            "Focus scout",
            "Contract focus scout task",
            "Focus scout done.",
        );
        let live = chip_key(&app, "Focus scout").expect("live chip");
        let run_id = run_id_of(&live).to_owned();
        app.h.focus(&live);
        app.pump();
        assert!(app.h.focused().is_some_and(|k| k.ends_with(&format!("subagent-chip:{run_id}"))));
        child.push("Report.");
        child.finish(false);
        app.wait_until("the parent turn settled", |a| a.has_text_containing("Focus scout done."));
        app.wait_until("the persisted chip", |a| chip_key(a, "Focus scout").is_some());
        let focused = app.h.focused().unwrap_or_default();
        assert!(
            focused.ends_with(&format!("subagent-chip:{run_id}")),
            "focus stays on the run's chip after it is persisted, got {focused:?}"
        );
    }
}

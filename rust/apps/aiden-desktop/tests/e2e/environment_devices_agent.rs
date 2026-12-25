//! port-of: tests/e2e/environment-devices-agent.spec.ts

use aiden_core::Platform;
use aiden_desktop::environment_ui::launcher::LAUNCHER_MORE_KEY;
use aiden_e2e::{AppHarness, E2E_ASSISTANT_RESPONSE, Options, ScriptedCall, ToolScenario};
use aiden_shell::top_bar::ENVIRONMENT_TOGGLE_KEY;

use crate::environment_devices_support::{FakeDeviceBackend, IOS_NAME, IOS_UDID, TestPortsGuard, click_in_view};

fn call(name: &str, entries: &[(&str, aiden_json::Value)]) -> ScriptedCall {
    let mut arguments = aiden_json::Object::new();
    for (key, value) in entries {
        arguments.insert(*key, value.clone());
    }
    ScriptedCall { name: name.to_owned(), arguments }
}

fn tool_names(body: &aiden_json::Value) -> Vec<String> {
    body.get("tools")
        .and_then(aiden_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            tool.get("function").and_then(|f| f.get("name")).and_then(aiden_json::Value::as_str).map(str::to_owned)
        })
        .collect()
}

/// ts: agent access admits device tools, pins agent-device on PATH, asks before closing, and revokes cleanly
#[test]
fn agent_access_admits_device_tools_pins_agent_device_on_path_asks_before_closing_and_revokes_cleanly() {
    let backend = FakeDeviceBackend::new().with_agent_not_installed();
    let _guard = TestPortsGuard::install(backend.clone());
    let mut app = AppHarness::launch(
        Options::default()
            .with_platform(Platform::MacOs)
            .with_workspace("Aiden E2E workspace")
            .with_env("AIDEN_EXPERIMENTAL_DEVICES", "1"),
    );
    app.finish_lm_studio_onboarding();

    // Without agent access, a generation never sees device tools.
    app.send("Hello before simulators.");
    app.wait_for_reply(E2E_ASSISTANT_RESPONSE);
    let before = app.provider.requests();
    assert!(!before.is_empty());
    for request in &before {
        let names = tool_names(&request.body);
        assert!(names.iter().all(|name| !name.starts_with("device_")), "device tools leaked: {names:?}");
    }

    // Agent access is granted from the picker and installs agent-device, pins PATH and admits the tools.
    app.click_key(ENVIRONMENT_TOGGLE_KEY);
    app.wait_until("launcher", |a| a.h.by_key(LAUNCHER_MORE_KEY).is_some());
    app.click_key(LAUNCHER_MORE_KEY);
    click_in_view(&mut app, "env-launch-devices");
    app.wait_until("devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
    click_in_view(&mut app, "devices-enable-consent");
    app.wait_until("the simulator row", |a| a.role("button", &format!("Open {IOS_NAME}")).is_some());
    click_in_view(&mut app, "devices-agent-access");
    app.wait_until("agent access granted", |a| {
        a.h.state().devices.service_state.as_ref().is_some_and(|st| st.consent.agent_access)
    });
    assert!(backend.calls().iter().any(|c| c == "ensureAgentReady:true"));
    let pinned = app.h.state().devices.agent_path_pinned.clone().expect("agent shim pinned on PATH");
    assert!(pinned.join("agent-device").exists());

    // Closing the panel makes device_open float the device over the chat by default.
    app.click_button("Close environment panel");
    app.wait_until("the environment panel to close", |a| a.h.by_key("environment-devices-panel").is_none());

    let prompt = "Simulator agent scenario: open the phone and check it.";
    let calls = vec![
        call("device_list", &[]),
        call("device_open", &[]),
        call("device_screenshot", &[]),
        call(
            "run_command",
            &[
                ("command", aiden_json::Value::from("command -v agent-device && agent-device --version")),
                ("description", aiden_json::Value::from("Checks that agent-device is installed")),
            ],
        ),
        call(
            "run_command",
            &[
                ("command", aiden_json::Value::from("agent-device snapshot -i")),
                ("description", aiden_json::Value::from("Takes a snapshot of the device screen")),
            ],
        ),
    ];
    let names: Vec<String> = calls.iter().map(|c| c.name.clone()).collect();
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls,
            final_text: "The simulator agent scenario finished.".to_owned(),
        })
        .expect("enqueue the simulator scenario");
    app.send_with_button(prompt);
    app.wait_for_reply("The simulator agent scenario finished.");
    let state = scenario.state();
    assert_eq!(state.error, None, "device scenario failed: {state:?}");
    assert!(state.completed);
    assert_eq!(state.issued_tool_names, names);
    let listed = aiden_json::to_string(&state.results[0].1);
    let opened = aiden_json::to_string(&state.results[1].1);
    let shot_raw = aiden_json::to_string(&state.results[2].1);
    let shot = state.results[2].1.as_str().map_or_else(|| shot_raw.clone(), str::to_owned);
    assert!(listed.contains(IOS_UDID), "device_list output: {listed}");
    assert!(opened.contains(IOS_UDID), "device_open output: {opened}");
    assert!(opened.contains("--config") && opened.contains("--session") && opened.contains("snapshot -i"));
    assert!(!opened.to_lowercase().contains("adb") && !opened.to_lowercase().contains("android"));
    // The screenshot reached the model as an image.
    assert!(shot.contains("\"width\":46") && shot.contains("\"height\":100"), "device_screenshot output: {shot}");
    assert!(
        app.provider
            .requests()
            .iter()
            .any(|request| aiden_json::to_string(&request.body).contains("data:image/png;base64,iVBORw0KGgo")),
        "the screenshot image never reached the model"
    );

    // device_open floated this chat's live device over the transcript.
    app.wait_until("the floating device player", |a| a.h.by_key("device-mini-player").is_some());
    app.wait_until("the floating live screen", |a| {
        a.h.state().devices.ui.frame.is_some()
            && a.h.state().devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });
    assert!(app.h.by_key("environment-devices-panel").is_none());
    click_in_view(&mut app, "mini-dock");
    app.wait_until("the player to dock into its tab", |a| a.h.by_key("device-mini-player").is_none());
    app.wait_until("the devices panel", |a| a.h.by_key("environment-devices-panel").is_some());
    assert_eq!(app.h.state().environment_ui.active_tab, aiden_desktop::environment_ui::EnvironmentTab::Devices);
    app.wait_until("the live viewer", |a| {
        a.h.state().devices.ui.frame.is_some()
            && a.h.state().devices.ui.stream_status == aiden_feature_devices::ViewerStreamStatus::Live
    });
    // The docked device is selected under its device-named tab.
    let active_chat_id = app.h.state().devices.ui.active_chat_id.clone().expect("active chat id");
    let expected_tab_key = aiden_devices::client::device_tab_key("local", IOS_UDID);
    assert_eq!(
        app.h.state().devices.ui.workspace.tabs(&active_chat_id).active.as_deref(),
        Some(expected_tab_key.as_str())
    );
    assert!(app.has_state("tab", IOS_NAME, "selected"));
    assert!(app.has_text(IOS_NAME));

    // The agent daemon was started, the pinned shim ran the CLI, and the launcher kept its token out
    // of the CLI's env.
    let agent_calls = backend.agent_calls();
    assert!(
        agent_calls.iter().any(|c| {
            c.get("args").and_then(serde_json::Value::as_array).is_some_and(|args| {
                args.iter().any(|a| a.as_str() == Some("--version"))
                    || args.iter().any(|a| a.as_str() == Some("snapshot"))
            })
        }),
        "fake agent was never run: {agent_calls:?}"
    );
    assert!(agent_calls.iter().all(|c| c.get("daemonEnv").and_then(serde_json::Value::as_bool) == Some(false)));

    // Ask holds device_close for review. The seeded Full access workspace reads as a customized Never ask.
    app.click_button("Close environment panel");
    app.click_starting("button", "Approvals: Never ask");
    app.click_role("radio", "Approvals: Ask");
    app.wait_until("the Approvals chip closes on Ask", |a| {
        a.starting_with("button", "Approvals: Ask.")
            .is_some_and(|b| !a.has_state("button", b.name().unwrap_or_default(), "expanded"))
    });
    let close_prompt = "Simulator agent scenario: close the phone when I allow it.";
    let closing = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: close_prompt.to_owned(),
            calls: vec![call("device_close", &[])],
            final_text: "The simulator is closed.".to_owned(),
        })
        .expect("enqueue the close scenario");
    app.send_with_button(close_prompt);
    app.wait_until("Allow once", |a| a.button("Allow once").is_some());
    assert!(app.has_text_containing("Close simulator in the Simulator tab. It keeps running."));
    assert!(!closing.state().completed);
    app.click_button("Allow once");
    app.wait_for_reply("The simulator is closed.");
    assert_eq!(closing.state().error, None);
    app.wait_until("the session to close", |a| {
        a.h.state().devices.service_state.as_ref().is_some_and(|st| st.sessions.is_empty())
    });
    // The closed device's tab disappears.
    assert!(
        app.h
            .state()
            .devices
            .ui
            .workspace
            .tabs(&active_chat_id)
            .visible(&[], |_, _| Some(IOS_NAME.to_owned()))
            .is_empty()
    );
    assert!(app.role("tab", IOS_NAME).is_none());

    // Revoking agent access removes the tools from the next generation.
    if app.h.by_key("environment-devices-panel").is_none() {
        app.click_key(ENVIRONMENT_TOGGLE_KEY);
        app.wait_until("the environment panel", |a| a.h.by_key("environment-views-tablist").is_some());
        if app.h.by_key("environment-devices-panel").is_none() {
            app.click_role("tab", "Device");
        }
    }
    app.wait_until("the devices picker", |a| {
        a.h.by_key("environment-devices-panel").is_some() && a.role("button", &format!("Open {IOS_NAME}")).is_some()
    });
    click_in_view(&mut app, "devices-agent-access");
    app.wait_until("agent access revoked", |a| {
        a.h.state().devices.service_state.as_ref().is_some_and(|st| !st.consent.agent_access)
    });
    assert!(backend.calls().iter().any(|c| c == "stopAgent"));
    assert!(app.h.state().devices.agent_path_pinned.is_none());
    app.click_button("Close environment panel");
    let request_start = app.provider.requests().len();
    let after_prompt = "Simulator agent scenario: anything after revoke.";
    let after = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: after_prompt.to_owned(),
            calls: Vec::new(),
            final_text: "No simulator tools now.".to_owned(),
        })
        .expect("enqueue the revoked scenario");
    app.send_with_button(after_prompt);
    app.wait_for_reply("No simulator tools now.");
    assert!(after.state().completed);
    let revoked: Vec<_> = app
        .provider
        .requests()
        .into_iter()
        .skip(request_start)
        .filter(|r| aiden_json::to_string(&r.body).contains(after_prompt))
        .collect();
    assert!(!revoked.is_empty());
    for request in revoked {
        let names = tool_names(&request.body);
        assert!(names.iter().all(|name| !name.starts_with("device_")), "device tools after revoke: {names:?}");
    }
}

//! Turns the main window does not show: a paired phone's and Quick Chat's. They declare the same
//! tools, and hear why one cannot run before anyone is asked to approve it.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::json;

use super::{call, words};
use crate::local_host_adapter::{create_chat, launch_and_pair, open_chat, phone_turn};
use crate::quick_chat_approval::{open_quick_chat, qc_button_key, quick_chat_send};

fn script(app: &AppHarness, prompt: &str, calls: Vec<ScriptedCall>) -> aiden_fake_provider::ToolScenarioHandle {
    let final_text = format!("Done with: {prompt}");
    app.provider.enqueue_tool_scenario(ToolScenario { prompt: prompt.to_owned(), calls, final_text }).expect("a reply")
}

/// rust-only: a phone's turn is told that a terminal and an image run need the desktop, without a
/// card in either place (`turnToolRefusal` before `runPreToolUseHooks` and the approval)
#[test]
fn a_phones_turn_hears_what_needs_the_desktop_before_anyone_is_asked() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, port, credential, _device) = launch_and_pair(true, true);
    let chat_id = create_chat(port, &credential);
    open_chat(&mut app, &chat_id);
    let prompt = "Open a terminal and draw";
    let run = json!({ "action": "run_workflow", "workflowId": "starter" });
    let calls = vec![call("terminal_panel", json!({ "action": "open" })), call("create_images_studio", run)];
    let scenario = script(&app, prompt, calls);
    phone_turn(port, &credential, &chat_id, "turn-start-key-desktop001", prompt);
    app.wait_until("a card or the reply", |a| a.button("Allow once").is_some() || scenario.state().completed);
    assert!(app.button("Allow once").is_none(), "nobody is asked about a call that cannot run");
    let answers: Vec<String> = scenario.state().results.iter().map(|(_, answer)| words(answer)).collect();
    for (answer, tool) in answers.iter().zip(["terminal_panel", "create_images_studio"]) {
        assert!(answer.contains(&format!("{tool} is only available in an attended desktop Aiden window.")), "{answer}");
    }
    assert_eq!(answers.len(), 2);
    assert_eq!(app.state().terminal.all_panes().count(), 0);
}

/// rust-only: Quick Chat does not open a terminal in the main window's drawer (`termOwner`)
#[test]
fn quick_chat_is_told_that_terminals_are_in_the_main_window() {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    // Quick Chat opens in the workspace the person was in last.
    app.with_app(|s| {
        let last =
            json!({ "quickChatDefaultPersistence": "lastWorkspace", "lastWorkspaceId": aiden_e2e::E2E_WORKSPACE_ID });
        s.services.settings.set(&last).expect("save the setting");
        s.reload_settings();
    });
    let prompt = "Open a terminal from here";
    let scenario = script(&app, prompt, vec![call("terminal_panel", json!({ "action": "open" }))]);
    open_quick_chat(&mut app);
    quick_chat_send(&mut app, prompt);
    app.wait_until("a card or the reply", |a| qc_button_key(a, "Allow once").is_some() || scenario.state().completed);
    assert!(qc_button_key(&app, "Allow once").is_none(), "nobody is asked about a call that cannot run");
    let answer = scenario.state().results.iter().map(|(_, answer)| words(answer)).collect::<String>();
    assert!(answer.contains("Terminal panel is only available in the main Aiden window."), "{answer}");
    assert_eq!(app.state().terminal.all_panes().count(), 0);
}

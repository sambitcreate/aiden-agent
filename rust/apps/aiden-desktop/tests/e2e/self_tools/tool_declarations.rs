//! rust-only: what a model is told about its tools in a real chat is what main tells it
//! (`parity/fixtures/tool-schemas/declarations.json`, written by main's own factories).

use std::collections::BTreeMap;

use aiden_computer_use::fake_driver::FakeCuaDriver;
use aiden_core::Platform;
use aiden_e2e::{AppHarness, Options};
use aiden_json::{Object, Value};
use aiden_testkit::{published_nowhere, published_tools};

use crate::design_mode::{scripted, type_slash_command};

/// Main writes `maxLength` where it means a list's `maxItems` (mcp-manage-tool.ts and
/// provider-manage-tool.ts), so its limit never applies; here it does (ELECTRON-DEFECTS.md).
const LIMITS_FIXED: [&str; 2] = ["aiden_manage_mcp", "aiden_manage_providers"];

/// What main says of `render_artifact` with a design canvas, and without one as in the fixture
/// (generative-ui-extension.ts:426-430 and 442-446; llm-client.ts:4070 tells it of the canvas).
const DESIGN_CANVAS_WORDS: [(&str, &str); 2] = [
    (
        "Use this only for small charts, diagrams, or widgets that support the reply; pages, screens, and UI mockups go on the design canvas as live app routes or component cards instead. ",
        "Use this for charts, diagrams, dashboards, interactive explainers, or UI mockups instead of huge Markdown tables. ",
    ),
    ("for multi-panel charts and wide tables.", "for dashboards, UI mockups, multi-panel layouts, and wide tables."),
];

/// `render_artifact` as a chat without a design canvas has it, once it is seen to be the design chat's.
fn without_design_canvas(tool: &(String, Value)) -> (String, Value) {
    let (mut description, mut parameters) = (tool.0.clone(), aiden_json::to_string(&tool.1));
    let [(about, plain_about), (layout, plain_layout)] = DESIGN_CANVAS_WORDS;
    assert!(description.contains(about) && parameters.contains(layout), "not a design chat's: {tool:?}");
    description = description.replace(about, plain_about);
    parameters = parameters.replace(layout, plain_layout);
    (description, aiden_json::parse(&parameters).expect("the parameters"))
}

/// The tools of the newest chat request: name, then description and parameters.
fn declared(app: &AppHarness) -> BTreeMap<String, (String, Value)> {
    let requests = app.provider.requests();
    let chat = requests.iter().rev().find(|request| request.body.get("tools").is_some()).expect("a chat request");
    let tools = chat.body.get("tools").and_then(Value::as_array).expect("tools");
    tools
        .iter()
        .map(|tool| {
            let tool = tool.get("function").unwrap_or(tool);
            let text = |key: &str| tool.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            (text("name"), (text("description"), tool.get("parameters").cloned().unwrap_or(Value::Null)))
        })
        .collect()
}

/// Sends `prompt`; the model answers with these calls, then a last word.
fn ask(app: &mut AppHarness, prompt: &str, calls: Vec<(&str, Object)>) {
    let scenario = scripted(app, prompt, calls, "Done.");
    app.send(prompt);
    app.wait_until("the turn to end", |a| scenario.state().completed && a.state().turns.live.is_empty());
    assert_eq!(scenario.state().error, None);
}

/// Sends `prompt`, which the test model answers with its usual words.
fn say(app: &mut AppHarness, prompt: &str) {
    app.send(prompt);
    app.wait_until("the reply to end", |a| {
        let asked = a.provider.requests().iter().any(|request| aiden_json::to_string(&request.body).contains(prompt));
        asked && a.state().turns.live.is_empty()
    });
}

/// Starts a chat and turns its design canvas on; the last request then declares the tools.
fn open_design_chat(app: &mut AppHarness, number: usize) {
    say(app, &format!("Tools test: hello {number}."));
    app.wait_until("the saved chat", |a| a.state().top.persisted);
    type_slash_command(app, "/design");
    say(app, &format!("Tools test: what can you load {number}?"));
}

#[test]
fn a_workspace_chat_s_tools_are_declared_as_main_declares_them() {
    let mut app = AppHarness::launch(
        Options::default().with_platform(Platform::MacOs).with_workspace("Website").with_workspace_permission("full"),
    );
    app.finish_lm_studio_onboarding();
    let driver = FakeCuaDriver::default_macos_desktop();
    app.state().services.computer_use.set_driver_factory_for_tests(Some(driver.factory()));
    app.state().services.computer_use.set_enabled(true).expect("Computer Use is on");
    app.h.update(|s, _| {
        s.services
            .stores
            .settings
            .mutate(|doc| {
                let root = doc.as_object_mut().expect("settings.json is an object");
                if !root.contains_key("settings") {
                    root.insert("settings", Value::Object(Object::new()));
                }
                let settings = root.get_mut("settings").and_then(Value::as_object_mut).expect("the settings");
                settings.insert("appControlPolicy", Value::from("safe"));
                settings.insert("memoryEnabled", Value::Bool(true));
                Ok(())
            })
            .expect("save the settings");
        s.reload_settings();
        s.sync();
    });
    open_design_chat(&mut app, 0);
    let mut tools = declared(&app);

    // The rarely used tools are declared once the model loads them. All of them at once do not fit
    // the test model's context, so each chat loads a part.
    let main = published_tools();
    let mut parts: Vec<(usize, Vec<Value>)> = Vec::new();
    for line in tools["load_tools"].0.lines() {
        let Some((name, _)) = line.strip_prefix("- ").and_then(|line| line.split_once(": ")) else { continue };
        let size = main.get(name).map_or(0, |tool| aiden_json::to_string(tool).len());
        match parts.last_mut() {
            Some((sum, names)) if *sum + size <= 20_000 && names.len() < 20 => {
                *sum += size;
                names.push(Value::from(name));
            }
            _ => parts.push((size, vec![Value::from(name)])),
        }
    }
    for (index, (_, names)) in parts.into_iter().enumerate() {
        app.click_button("New Agent");
        open_design_chat(&mut app, index + 1);
        let mut arguments = Object::new();
        arguments.insert("names", Value::Array(names));
        ask(&mut app, &format!("Tools test: load part {index}."), vec![("load_tools", arguments)]);
        tools.extend(declared(&app));
    }

    let names: Vec<&str> = tools.keys().map(String::as_str).collect();
    for name in OFFERED {
        assert!(names.contains(name), "{name} is not offered: {names:?}");
    }
    tools.remove("load_tools");
    let render_artifact = without_design_canvas(&tools["render_artifact"]);
    tools.insert("render_artifact".to_owned(), render_artifact);
    let mut wrong = Vec::new();
    for (name, (description, parameters)) in &tools {
        let Some(difference) = published_nowhere(name, description, parameters) else { continue };
        let fixed_limit =
            |line: &str| line.contains(".maxLength is missing: ") || line.contains(".maxItems is not main's: ");
        if LIMITS_FIXED.contains(&name.as_str()) && difference.lines().all(fixed_limit) {
            continue;
        }
        wrong.push(difference);
    }
    assert!(wrong.is_empty(), "{} tools differ from main's:\n{}", wrong.len(), wrong.join("\n"));
}

/// What such a chat offers, so that a lost tool is not taken for an equal one.
const OFFERED: &[&str] = &[
    "advisor",
    "aiden_manage_mcp",
    "aiden_usage",
    "ask_user_question",
    "background_job",
    "browser",
    "canvas_inspect",
    "canvas_place_frame",
    "canvas_read",
    "canvas_update_frame",
    "child_chats",
    "codemode",
    "computer_use",
    "design_app",
    "design_system",
    "display_image",
    "edit_file",
    "forget_fact",
    "generate_image",
    "hooks",
    "read_file",
    "remember_fact",
    "render_artifact",
    "render_ui",
    "run_command",
    "schedule_task",
    "subagent",
    "todo",
    "tool_search",
    "vcc_recall",
    "workspace_artifact",
    "write_file",
];

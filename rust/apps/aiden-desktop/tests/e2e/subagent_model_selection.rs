//! Rust-only: a helper runs on the model its task asks for (TS llm-client `subagentModelPolicy` +
//! `createSubagentChildModelResolver` -> supervisor `selectChildModel`). No TS test drives this
//! through the app; these connect LM Studio with two models, launch a foreground scout through the
//! real desktop supervisor, and read which model the child's request named on the loopback fake.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

fn launch_with_two_models() -> AppHarness {
    let mut app = AppHarness::launch(Options {
        catalog: Some(vec!["aiden-e2e-default".to_owned(), "aiden-e2e-second".to_owned()]),
        ..Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full")
    });
    app.finish_lm_studio_onboarding();
    app
}

/// The `model` field of the first request whose user turn carries `marker`.
fn requested_model(app: &AppHarness, marker: &str) -> Option<String> {
    app.provider.requests().into_iter().find_map(|request| {
        let body = request.body.as_object()?;
        let messages = body.get("messages")?.as_array()?;
        let is_child = messages.iter().any(|m| {
            m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user")
                && aiden_json::to_string(m).contains(marker)
        });
        if !is_child {
            return None;
        }
        body.get("model").and_then(Value::as_str).map(str::to_owned)
    })
}

/// Whether the parent's request for `prompt` declared the subagent task `model` field.
fn parent_declares_model_choice(app: &AppHarness, prompt: &str) -> bool {
    app.provider.requests().into_iter().any(|request| {
        let Some(body) = request.body.as_object() else { return false };
        let is_parent = body.get("messages").and_then(Value::as_array).is_some_and(|messages| {
            messages.iter().any(|m| {
                m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user")
                    && aiden_json::to_string(m).contains(prompt)
            })
        });
        let declared = body.get("tools").and_then(Value::as_array).is_some_and(|tools| {
            tools.iter().any(|tool| {
                let Some(function) = tool.as_object().and_then(|t| t.get("function")).and_then(Value::as_object) else {
                    return false;
                };
                function.get("name").and_then(Value::as_str) == Some("subagent")
                    && aiden_json::to_string(function.get("parameters").unwrap_or(&Value::Null))
                        .contains("Omit to inherit the current model.")
            })
        });
        is_parent && declared
    })
}

fn run_scout(app: &mut AppHarness, case: &str, marker: &str, model: Option<&str>) -> String {
    let child = app.provider.enqueue_streamed_reply(marker).expect("enqueue child");
    let mut task = aiden_json::json!({ "role": "scout", "label": "Look around", "task": marker });
    if let Some(model) = model {
        task.as_object_mut().unwrap().insert("model".to_owned(), Value::from(model));
    }
    let prompt = format!("Model selection: send a helper ({case}).");
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.clone(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({ "execution": "foreground", "tasks": [task] })),
            }],
            final_text: "The helper reported back.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(&prompt);
    if !app.try_wait_until(20_000, &|a| requested_model(a, marker).is_some()) {
        let last = app.provider.requests().last().map(|r| aiden_json::to_string(&r.body)).unwrap_or_default();
        panic!("child model request never sent; last request: {last}");
    }
    child.push("Looked around.");
    child.finish(false);
    app.wait_until("parent turn settles", |a| a.has_text_containing("The helper reported back."));
    assert!(scenario.state().error.is_none(), "{:?}", scenario.state().error);
    assert!(parent_declares_model_choice(app, &prompt), "the subagent tool offers a model choice");
    requested_model(app, marker).expect("child request")
}

/// A task that names another connected model runs its child on that model.
#[test]
fn a_helper_task_that_names_another_connected_model_runs_on_it() {
    let mut app = launch_with_two_models();
    let provider_id = app
        .state()
        .providers
        .list
        .iter()
        .find(|p| p.models.iter().any(|m| m == "aiden-e2e-second"))
        .map(|p| p.id.clone())
        .expect("LM Studio lists the second model");
    let model = run_scout(
        &mut app,
        "requested",
        "E2E model selection child (requested)",
        Some(&format!("{provider_id}/aiden-e2e-second")),
    );
    assert_eq!(model, "aiden-e2e-second");
}

/// With no model in the task, the child keeps the parent's model.
#[test]
fn a_helper_task_without_a_model_runs_on_the_parent_model() {
    let mut app = launch_with_two_models();
    let model = run_scout(&mut app, "inherited", "E2E model selection child (inherited)", None);
    assert_eq!(model, aiden_fake_provider::E2E_MODEL_ID);
}

/// rust-only: a strict scope saved in Settings keeps a helper off every model outside it (TS
/// `parseSubagentModelSettings` keeps `modelScope`, subagent-model-selection.ts:313).
#[test]
fn a_saved_strict_scope_refuses_a_model_outside_it() {
    let mut app = launch_with_two_models();
    let provider_id = app
        .state()
        .providers
        .list
        .iter()
        .find(|p| p.models.iter().any(|m| m == "aiden-e2e-second"))
        .map(|p| p.id.clone())
        .expect("LM Studio lists the second model");
    let scope = aiden_json::json!({ "mode": "selected", "patterns": ["inherit"], "strict": true });
    app.h.update(|s, _| {
        let models = aiden_json::json!({ "modelScope": scope });
        aiden_feature_settings::SettingsHost::set_subagent_models(s, Some(models)).expect("saved");
    });
    let marker = "E2E model selection child (out of scope)";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Model selection: send a helper (out of scope).".to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "foreground",
                    "tasks": [{
                        "role": "scout",
                        "label": "Look around",
                        "task": marker,
                        "model": format!("{provider_id}/aiden-e2e-second"),
                    }],
                })),
            }],
            final_text: "The helper stayed home.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button("Model selection: send a helper (out of scope).");
    app.wait_for_reply("The helper stayed home.");
    assert_ne!(requested_model(&app, marker).as_deref(), Some("aiden-e2e-second"), "{:?}", scenario.state().results);
}

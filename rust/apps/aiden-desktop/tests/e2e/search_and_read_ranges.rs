//! What the agent's `grep` and `read_file` reach in a real chat turn, read from the tool results the
//! app sends back to the model.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Value, json};

const PROMPT: &str = "Find where the needle is kept.";

fn call(name: &str, arguments: &Value) -> ScriptedCall {
    ScriptedCall { name: name.to_owned(), arguments: arguments.as_object().cloned().expect("an object") }
}

fn tool_results(app: &AppHarness) -> Vec<String> {
    let requests = app.provider.requests();
    let last = requests.iter().rev().find(|request| request.url.ends_with("/chat/completions")).expect("a request");
    last.body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        .map(|message| aiden_json::to_string(message.get("content").unwrap_or(&Value::Null)))
        .collect()
}

#[test]
fn a_turn_finds_text_deep_in_a_large_file_and_reads_just_those_lines() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Search Reach E2E"));
    app.finish_lm_studio_onboarding();
    // Past the 512 kB that one file's search used to stop at, so the match was reported as missing.
    let filler = format!("{}\n", "x".repeat(99)).repeat(9_000);
    std::fs::write(app.workspace_dir().join("large.log"), format!("{filler}the needle is here\nlast line\n"))
        .expect("write the large file");
    app.provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: PROMPT.to_owned(),
            calls: vec![
                call("grep", &json!({ "pattern": "needle is" })),
                call("read_file", &json!({ "path": "large.log", "offset": 9_001, "limit": 1 })),
            ],
            final_text: "It is in the large log.".to_owned(),
        })
        .expect("scripted turn");
    app.send(PROMPT);
    app.wait_until("the turn finishes", |a| {
        a.has_text_containing("It is in the large log.") && a.state().turns.live.is_empty()
    });

    let results = tool_results(&app);
    let [found, read] = results.as_slice() else { panic!("two tool results: {}", results.len()) };
    assert!(found.contains("large.log") && found.contains("the needle is here"), "{found}");
    assert!(read.contains("9001") && read.contains("the needle is here"), "{read}");
    assert!(!read.contains("xxxx") && !read.contains("last line"), "only the asked line is read: {read}");
}

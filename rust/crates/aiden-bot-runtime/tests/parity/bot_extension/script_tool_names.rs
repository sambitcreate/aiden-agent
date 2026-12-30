//! How a Bot's script names a tool: Pi 1.10.0's lookup under the errors a Bot's script gets.

use std::sync::Arc;

use serde_json::json;

use super::{CountingTool, runtime_recording, script_turn, unsafe_tool};

/// rust-only: another spelling and a namespace reach the tool, which `Object.keys` still lists, and a
/// failure is thrown there as it is for the tool's own name
#[tokio::test]
async fn a_script_reaches_a_tool_by_another_spelling_and_through_its_namespace() {
    let read = Arc::new(CountingTool::new("docs__read"));
    let (asked, mut config) = runtime_recording(vec![unsafe_tool(&read).mcp()], None);
    let (_, _, text) = script_turn(
        Arc::clone(&asked),
        config,
        "text(Object.keys(tools).join(','));\n\
         for (const read of [tools.docs__read, tools.Docs__Read, tools.docs.read]) text(await read({ text: 'notes' }));\n\
         try { tools.mail__send({}) } catch (error) { text(error.message) }",
        None,
    )
    .await;
    assert_eq!(*read.executions.lock().unwrap(), vec![json!({ "text": "notes" }); 3], "{text}");
    assert!(text.lines().any(|line| line == "docs__read"), "{text}");
    assert!(text.contains("tools.mail__send does not exist."), "{text}");

    let refused = Arc::new(CountingTool::new("docs__read"));
    (_, config) = runtime_recording(vec![unsafe_tool(&refused).mcp()], None);
    config.turn_allows = Some(Arc::new(|name, _| name != "docs__read"));
    let (_, _, text) = script_turn(
        asked,
        config,
        "for (const read of [tools.docs__read, tools.docs.read]) try { await read({}); text('ran') } catch (error) { text(error.message) }",
        None,
    )
    .await;
    assert_eq!(text.matches("This tool is not available on this turn.").count(), 2, "{text}");
    assert!(!text.contains("ran"), "{text}");
    assert!(refused.executions.lock().unwrap().is_empty());
}

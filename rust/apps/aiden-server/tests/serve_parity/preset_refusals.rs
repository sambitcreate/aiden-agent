//! `aiden mcp preset` for the connections that need a key of the person's own.
//!
//! port-of: packages/cli/tests/parity.test.mjs

use aiden_server::serve_parity::mcp_and_oauth::mcp_command;
use serde_json::json;

use crate::serve_parity::mcp_and_oauth::write_json_arg;
use crate::serve_parity::support::temp_dir;

/// ts: MCP presets that need an API key are refused with a server file to add instead
#[tokio::test]
async fn mcp_presets_that_need_an_api_key_are_refused_with_a_server_file_to_add_instead() {
    let tmp = temp_dir();
    let dir = tmp.path().to_path_buf();
    let run = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|&arg| arg.to_owned()).collect();
        let dir = dir.clone();
        async move { mcp_command(&dir, &args).await }
    };
    for (id, key) in
        [("github", "GitHub personal access token"), ("composio", "Composio API key"), ("umami", "Umami Cloud API key")]
    {
        let error = run(&["preset", id]).await.unwrap_err();
        assert!(error.contains(key) && error.contains("aiden mcp add <file>"), "{error}");
        assert_eq!(run(&["list"]).await.unwrap(), json!([]));
        // The printed file, with a key filled in, is what `mcp add` takes.
        let filled = error[error.find('{').unwrap()..].replace("<key>", &format!("synthetic-{id}-key"));
        let file = write_json_arg(&dir, &format!("{id}.json"), &serde_json::from_str(&filled).unwrap());
        run(&["add", &file]).await.unwrap();
        let listed = run(&["list"]).await.unwrap();
        let saved = listed.as_array().unwrap().iter().find(|server| server["presetId"] == id).unwrap();
        assert!(!saved.to_string().contains(&format!("synthetic-{id}-key")), "list never shows the key");
        run(&["remove", saved["id"].as_str().unwrap()]).await.unwrap();
    }
    assert!(run(&["preset", "linear"]).await.is_ok(), "a preset that signs in with OAuth is not refused");
    assert!(run(&["preset", "imcp"]).await.unwrap_err().contains("in Aiden Agent"));
    assert_eq!(run(&["preset", "nothing"]).await.unwrap_err(), "MCP preset not found.");
    assert_eq!(run(&["preset"]).await.unwrap_err(), "Provide a server JSON file or preset id.");
}

//! port-of: renderer/shared/aiden-mcp-token-env.test.ts

use std::process::Command;

use aiden_mcp_server::aiden_mcp_token_env_name;

struct AppEntry<'a> {
    id: &'a str,
    name: &'a str,
    token: &'a str,
}

const APPS: [AppEntry<'static>; 4] = [
    AppEntry { id: "device_k3j9qxa1", name: "Claude Code", token: "first-token" },
    AppEntry { id: "device_p7qd2mb2", name: "Claude Code", token: "second-token" },
    AppEntry { id: "device_zz81aa03", name: "🤖 Codex — work laptop, the long one", token: "third-token" },
    AppEntry { id: "device_9x", name: "!!!", token: "fourth-token" },
];

/// ts: each app's token variable is a shell name that only that app's export sets
#[test]
fn each_apps_token_variable_is_a_shell_name_that_only_that_apps_export_sets() {
    let mut lines = Vec::new();
    for app in &APPS {
        let var = aiden_mcp_token_env_name(app.id, app.name);
        lines.push(format!("export {var}='{}'", app.token));
    }
    for app in &APPS {
        let var = aiden_mcp_token_env_name(app.id, app.name);
        lines.push(format!("printf '%s\\n' \"${var}\""));
    }
    let script = lines.join("\n");
    let output = Command::new("/bin/sh").args(["-c", &script]).output().expect("/bin/sh failed");
    assert!(output.status.success(), "stderr: {}", String::from_utf8_lossy(&output.stderr));
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let got: Vec<&str> = stdout.trim().split('\n').collect();
    let expected: Vec<&str> = APPS.iter().map(|app| app.token).collect();
    assert_eq!(got, expected);
}

/// ts: the variable name tells the person which app's token it holds
#[test]
fn the_variable_name_tells_the_person_which_apps_token_it_holds() {
    assert_eq!(aiden_mcp_token_env_name("device_k3j9qxa1", "Claude Code"), "AIDEN_MCP_TOKEN_CLAUDE_CODE_K3J9QX");
    assert_eq!(aiden_mcp_token_env_name("device_p7qd2mb2", "Codex"), "AIDEN_MCP_TOKEN_CODEX_P7QD2M");
}

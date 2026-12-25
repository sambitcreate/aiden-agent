//! Packaged acceptance scripted sequence & validation (`scripts/bot-computers-packaged-acceptance-core.mjs`).

use regex::Regex;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::LazyLock;

use crate::types::{BOT_COMPUTER_LINUX_SHELL_USER, BOT_COMPUTER_SHELL_TOOL_NAME, BOT_COMPUTER_TOOL_NAME};

static NONCE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{4,64}$").expect("nonce regex"));

/// Build the shell command for the packaged acceptance check, refusing unsafe nonces.
pub fn acceptance_shell_command(nonce: &str) -> Result<String, String> {
    if !NONCE_RE.is_match(nonce) {
        return Err("Acceptance nonce contains unsafe characters.".to_owned());
    }
    let file = format!("\"$HOME/Shared/aiden-acceptance-{nonce}.txt\"");
    Ok(format!("printf '%s\\n' '{nonce}' > {file} && printf 'user:%s\\n' \"$(id -un)\" && uname -sm && cat {file}"))
}

/// What the shell step must have printed: the Bots' own user, a Linux guest, and the file it wrote.
fn check_shell_output(output: &str, nonce: &str) -> Result<(), String> {
    let lines: Vec<&str> = output.lines().map(str::trim).collect();
    let user = lines.iter().find_map(|line| line.strip_prefix("user:"));
    if user != Some(BOT_COMPUTER_LINUX_SHELL_USER) {
        let user = user.unwrap_or("an unknown user");
        return Err(format!("computer_shell ran as {user} instead of {BOT_COMPUTER_LINUX_SHELL_USER}."));
    }
    let is_linux = |line: &&str| matches!(line.split_whitespace().collect::<Vec<_>>()[..], ["Linux", _]);
    if !lines.iter().any(is_linux) {
        return Err("computer_shell did not print the Linux guest architecture.".to_owned());
    }
    if !lines.contains(&nonce) {
        return Err("computer_shell did not print the shared file it wrote.".to_owned());
    }
    Ok(())
}

/// Seeded loopback provider config for packaged acceptance.
pub fn acceptance_seeded_provider(port: u16) -> Value {
    json!({
        "baseUrl": format!("http://127.0.0.1:{port}/v1"),
        "model": "acceptance-loopback",
        "supportsImages": true,
        "supportsTools": true,
    })
}

/// Read Bot pause state from Aiden's pause file (`pause.json`).
pub fn read_bot_paused_from_file(pause_file: &Path, bot_id: &str) -> bool {
    let Ok(raw) = std::fs::read_to_string(pause_file) else {
        return false;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return false;
    };
    val.get(bot_id).and_then(Value::as_bool) == Some(true)
        || val.get("paused").and_then(Value::as_array).is_some_and(|arr| arr.iter().any(|v| v.as_str() == Some(bot_id)))
}

/// Scripted acceptance state machine driving `computer` + `computer_shell`.
#[derive(Debug, Clone)]
pub struct AcceptanceScript {
    pub nonce: String,
    pub max_waits: usize,
    step: usize,
    waits: usize,
    last_request_id: Option<String>,
    last_reply: Option<Value>,
}

impl AcceptanceScript {
    pub fn new(nonce: impl Into<String>, max_waits: usize) -> Result<Self, String> {
        let nonce = nonce.into();
        let _ = acceptance_shell_command(&nonce)?;
        Ok(Self { nonce, max_waits, step: 0, waits: 0, last_request_id: None, last_reply: None })
    }

    pub fn next_call(
        &mut self,
        request_id: Option<&str>,
        has_computer_tools: bool,
        supports_images: bool,
        last_tool_result: Option<&Value>,
    ) -> Result<Value, String> {
        if let Some(req_id) = request_id
            && self.last_request_id.as_deref() == Some(req_id)
            && let Some(prev) = &self.last_reply
        {
            return Ok(prev.clone());
        }
        if !has_computer_tools {
            return Ok(json!({ "type": "text", "text": "Waiting for acceptance prompt with computer tools." }));
        }
        if !supports_images {
            return Err("Model without image input cannot run acceptance.".to_owned());
        }

        let reply = match self.step {
            0 => {
                self.step = 1;
                json!({ "tool": BOT_COMPUTER_TOOL_NAME, "params": { "action": "capture" } })
            }
            1 => {
                let res = last_tool_result.ok_or("Missing capture result.")?;
                if res.get("imageMime").and_then(Value::as_str) != Some("image/jpeg") {
                    return Err("Capture must be image/jpeg.".to_owned());
                }
                let w = res.get("width").and_then(Value::as_f64).unwrap_or(1280.0);
                let h = res.get("height").and_then(Value::as_f64).unwrap_or(720.0);
                self.step = 2;
                json!({
                    "tool": BOT_COMPUTER_TOOL_NAME,
                    "params": {
                        "action": "click",
                        "coordinate": [(w / 2.0).floor(), (h / 2.0).floor()],
                        "intent": "Click an empty spot on the desktop"
                    }
                })
            }
            2 => {
                if let Some(res) = last_tool_result
                    && res.get("isError").and_then(Value::as_bool) == Some(true)
                {
                    return Err("Click was interrupted and did not land.".to_owned());
                }
                if let Some(res) = last_tool_result
                    && res
                        .get("text")
                        .and_then(Value::as_str)
                        .is_some_and(|t| t.contains("The person used the computer"))
                {
                    self.step = 3;
                    json!({ "tool": BOT_COMPUTER_TOOL_NAME, "params": { "action": "capture" } })
                } else {
                    self.waits += 1;
                    if self.waits > self.max_waits {
                        return Err("Timed out waiting for Take over.".to_owned());
                    }
                    json!({ "tool": BOT_COMPUTER_TOOL_NAME, "params": { "action": "wait", "seconds": 30 } })
                }
            }
            3 => {
                let cmd = acceptance_shell_command(&self.nonce)?;
                self.step = 4;
                json!({ "tool": BOT_COMPUTER_SHELL_TOOL_NAME, "params": { "command": cmd } })
            }
            _ => {
                if self.step == 4 {
                    let output = last_tool_result.and_then(|result| result.get("text")).and_then(Value::as_str);
                    check_shell_output(output.unwrap_or_default(), &self.nonce)?;
                    self.step = 5;
                }
                json!({ "type": "done", "text": format!("Acceptance complete ({})", self.nonce) })
            }
        };
        if let Some(req_id) = request_id {
            self.last_request_id = Some(req_id.to_owned());
            self.last_reply = Some(reply.clone());
        }
        Ok(reply)
    }

    pub fn verify_shared_file(&self, shared_dir: &Path) -> Result<(), String> {
        let expected = shared_dir.join(format!("aiden-acceptance-{}.txt", self.nonce));
        let got = std::fs::read_to_string(&expected)
            .map_err(|_| format!("Shared file {} never reached the Computer folder.", expected.display()))?;
        if got.trim_end() != self.nonce {
            return Err("Shared file content mismatch.".to_owned());
        }
        Ok(())
    }
}

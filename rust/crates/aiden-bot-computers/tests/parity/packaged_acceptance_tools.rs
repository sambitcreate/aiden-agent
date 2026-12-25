//! port-of: main/services/bot-computers/packaged-acceptance-tools.test.ts
//! Parity tests for `main/services/bot-computers/packaged-acceptance-tools.test.ts`.

use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_shell_tool::{BotComputerShellTool, ShellHostPort, ShellTurnOptions};
use aiden_bot_computers::computer_tool::{
    BotComputerTool, BotComputerToolState, BotComputerToolTurn, ComputerToolHostPort, ScreenOpenError,
};
use aiden_bot_computers::control::BotComputerControlRegistry;
use aiden_bot_computers::packaged_acceptance::AcceptanceScript;
use aiden_bot_computers::shared::BotComputerPointer;
use aiden_bot_computers::types::BotComputerErrorCode;
use aiden_bot_computers::types::{
    BotComputerCapture, BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerScreen,
    BotComputerSshEndpoint, BotComputerStartReason, BotComputerTakeOverSource, BotComputerVncEndpoint, CaptureOptions,
    KeyEvent, PointerEvent,
};
use async_trait::async_trait;
use serde_json::json;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

struct FakeAcceptanceScreen;

#[async_trait]
impl BotComputerScreen for FakeAcceptanceScreen {
    async fn capture(&self, _opts: CaptureOptions) -> Result<BotComputerCapture, String> {
        Ok(BotComputerCapture {
            image: vec![0xff, 0xd8, 0xff, 0xd9],
            mime_type: "image/jpeg".to_owned(),
            width: 1000,
            height: 600,
            framebuffer_width: 1000,
            framebuffer_height: 600,
        })
    }
    async fn pointer(&self, _ev: PointerEvent) -> Result<(), String> {
        Ok(())
    }
    async fn key(&self, _ev: KeyEvent) -> Result<(), String> {
        Ok(())
    }
    async fn close(&self) -> Result<(), String> {
        Ok(())
    }
}

struct FakeAcceptanceHost {
    control: BotComputerControlRegistry,
    took_over: AtomicBool,
    guest: tempfile::TempDir,
}

/// A stand-in guest: a home with `~/Shared`, and Linux's `uname`, `id` and scoped `sudo`.
fn guest() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(root.path().join("home/Shared")).unwrap();
    std::fs::create_dir(&bin).unwrap();
    for (name, script) in [
        ("uname", "[ \"$1\" = -sm ] && echo 'Linux aarch64'"),
        ("id", "[ \"$1\" = -un ] && printf '%s\\n' \"${FAKE_SUDO_USER:-lume}\""),
        (
            "sudo",
            "while [ \"$1\" != -- ]; do [ \"$1\" = -u ] && export FAKE_SUDO_USER=\"$2\"; shift; done\nshift; exec \"$@\"",
        ),
    ] {
        let path = bin.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    root
}

#[async_trait]
impl ComputerToolHostPort for FakeAcceptanceHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
        _on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        Ok(self.running_connection("bot-1").unwrap())
    }
    async fn screen(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        Ok(Arc::new(FakeAcceptanceScreen))
    }
    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        Some(BotComputerConnection {
            vm_name: "aiden-bot-1".to_owned(),
            ip: "127.0.0.1".to_owned(),
            vnc: BotComputerVncEndpoint { host: "127.0.0.1".to_owned(), port: 5900, password: String::new() },
            ssh: BotComputerSshEndpoint { host: "127.0.0.1".to_owned(), user: "bot".to_owned() },
        })
    }
    fn record_pointer(&self, _bot_id: &str, _pointer: BotComputerPointer) {}
    fn touch(&self, _bot_id: &str) {}
    fn set_activity(&self, _bot_id: &str, _text: Option<&str>) {}
    async fn sleep_ms(&self, ms: u64, cancel: Option<CancelToken>) -> Result<(), BotComputerError> {
        if ms >= 30_000 && !self.took_over.swap(true, Ordering::SeqCst) {
            self.control.take_over("bot-1", BotComputerTakeOverSource::Viewer);
            let control = self.control.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                control.give_back("bot-1");
            });
            if let Some(token) = cancel {
                token.cancelled().await;
                return Err(BotComputerError::new(
                    BotComputerErrorCode::Cancelled,
                    "The computer action was cancelled.",
                ));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ShellHostPort for FakeAcceptanceHost {
    async fn ensure_running(
        &self,
        _bot_id: &str,
        _reason: BotComputerStartReason,
        _cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        Ok(self.running_connection("bot-1").unwrap())
    }
    async fn run_guest_command(
        &self,
        _bot_id: &str,
        command: &str,
        _timeout_ms: u64,
        _max_output_bytes: usize,
        _cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        // The guest's own shell, run here as its user with the stand-ins in front.
        assert!(command.contains("/usr/bin/sudo -n -H -u 'aiden-bot' -- /bin/sh -c "), "{command}");
        let bin = self.guest.path().join("bin");
        let home = self.guest.path().join("home");
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &command.replace("/usr/bin/sudo", &bin.join("sudo").display().to_string())])
            .current_dir(&home)
            .env_clear()
            .env("HOME", &home)
            .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
            .output()
            .unwrap();
        Ok(BotComputerGuestCommandResult {
            exit_code: output.status.code(),
            stdout: String::from_utf8(output.stdout).unwrap(),
            stderr: String::from_utf8(output.stderr).unwrap(),
            timed_out: false,
            truncated: false,
        })
    }
    fn touch(&self, _bot_id: &str) {}
}

/// ts: the packaged acceptance's calls are valid for the real computer tools, and it reads their results as they are written
#[tokio::test]
async fn acceptance_calls_work_against_real_computer_tools() {
    let control = BotComputerControlRegistry::new();
    let host =
        Arc::new(FakeAcceptanceHost { control: control.clone(), took_over: AtomicBool::new(false), guest: guest() });
    let state = BotComputerToolState::new(&control);
    let computer = BotComputerTool::new(
        "bot-1",
        "Bot",
        host.clone(),
        control.clone(),
        state,
        BotComputerToolTurn::default(),
        None,
    );
    let shell = BotComputerShellTool::new(
        "bot-1",
        "Bot",
        host.clone(),
        control.clone(),
        ShellTurnOptions { routine: false, unattended: None, unattended_wait_ms: None, give_back_budget: None },
    );

    let mut script = AcceptanceScript::new("acct_001", 3).unwrap();
    let c0 = script.next_call(None, true, true, None).unwrap();
    let r0 = computer.execute(&c0["params"], None).await.unwrap();
    assert!(!r0.is_error, "text: {}", r0.text);
    assert_eq!(r0.image_mime.as_deref(), Some("image/jpeg"));

    let c1 = script
        .next_call(
            None,
            true,
            true,
            Some(&json!({"imageMime": r0.image_mime, "width": r0.details.width, "height": r0.details.height})),
        )
        .unwrap();
    let r1 = computer.execute(&c1["params"], None).await.unwrap();
    assert!(!r1.is_error, "text: {}", r1.text);
    assert_eq!(r1.text, "Clicked at (500, 300).");

    let c2 = script.next_call(None, true, true, Some(&json!({"text": r1.text}))).unwrap();
    let r2 = computer.execute(&c2["params"], None).await.unwrap();
    assert!(!r2.is_error, "text: {}", r2.text);
    assert_eq!(r2.text, aiden_bot_computers::control::BOT_COMPUTER_GIVE_BACK_NOTE);

    let c3 = script.next_call(None, true, true, Some(&json!({"text": r2.text}))).unwrap();
    assert_eq!(c3["params"]["action"], "capture");
    let r3 = computer.execute(&c3["params"], None).await.unwrap();
    assert!(!r3.is_error, "text: {}", r3.text);
    assert_eq!(r3.image_mime.as_deref(), Some("image/jpeg"));

    let c4 = script.next_call(None, true, true, Some(&json!({"imageMime": r3.image_mime}))).unwrap();
    assert_eq!(c4["tool"], "computer_shell");
    let r4 = shell.execute(c4["params"]["command"].as_str().unwrap(), None).await.unwrap();
    assert!(!r4.is_error, "text: {}", r4.text);
    assert_eq!(r4.text, "user:aiden-bot\nLinux aarch64\nacct_001");

    let done = script.next_call(None, true, true, Some(&json!({"text": r4.text}))).unwrap();
    assert_eq!(done["type"], "done");
    script.verify_shared_file(&host.guest.path().join("home/Shared")).unwrap();
}

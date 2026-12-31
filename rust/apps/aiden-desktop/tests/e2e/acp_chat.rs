//! End-to-end desktop test: a chat on a Google Antigravity model runs through the real ACP route
//! (`PiRuntime::stream` -> `DesktopAcpBridge` -> `AcpHarnessProvider` -> `AcpHarnessRuntime` ->
//! a spawned agent process). The "installed runtime" is the in-tree protocol-faithful
//! `fake_acp_agent` (port of `main/services/acp/fixtures/fake-acp-agent.mjs`) laid out exactly the
//! way the installer leaves a real install, so nothing downloads and Google is never contacted.
//! Covers: Google sign-in from the setup dialog's "Sign in with Google" button (the agent's
//! authorization URL is opened in the browser, its loopback redirect completes sign-in, and the
//! catalog is discovered from the signed-in agent), a streamed reply, a permission request that
//! becomes a real desktop approval card (Allow writes the file in the workspace), Stop
//! cancelling a live ACP turn, an agent that hangs up on a tool call that waits for approval, and
//! an agent that dies with a cause in its error output.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiden_acp::antigravity::{
    ANTIGRAVITY_AGENT_NAME, ANTIGRAVITY_PROVIDER_ID, ANTIGRAVITY_VERSION, antigravity_release, antigravity_token_path,
};
use aiden_acp::harness::host_platform_key;
use aiden_core::OpenRequest;
use aiden_e2e::{AppHarness, Options};

fn fake_agent_bin() -> PathBuf {
    let exe = std::env::current_exe().expect("current_exe");
    let profile_dir = exe
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "debug" || name == "release"))
        .expect("cargo profile dir");
    let candidate = profile_dir.join("fake_acp_agent");
    // Always (re)build: a binary left from an older checkout would not answer the newer scripts.
    let target_dir = profile_dir.parent().expect("target dir");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let status = Command::new("cargo")
        .arg("build")
        .arg("--locked")
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("-p")
        .arg("aiden-acp-fake-agent")
        .arg("--bin")
        .arg("fake_acp_agent")
        .env("CARGO_TARGET_DIR", target_dir)
        .status()
        .expect("build fake_acp_agent");
    assert!(status.success(), "cargo build fake_acp_agent failed");
    assert!(candidate.is_file(), "expected fake agent at {}", candidate.display());
    candidate
}

/// What the runtime says when it dies at its start: while `<log>.dies` exists.
const DYING_WORDS: &str = "panic: no route to https://u:p@internal.example/v1";

/// Lays out `<userData>/acp/antigravity/runtime` the way a finished install leaves it:
/// `<platform>/active.json` and the version dir with its completion marker and both release
/// members at their exact sizes (sparse). The runtime executable starts the fake agent with the
/// real agent's identity. Nothing is signed in yet.
fn install_fake_runtime(user_data: &Path, agent: &Path, log: &Path) {
    let base = user_data.join("acp").join("antigravity");
    let platform = host_platform_key().expect("supported platform");
    let release = antigravity_release();
    let asset = release.platforms.get(&platform).expect("release asset for this platform");
    let platform_dir = base.join("runtime").join(platform.as_str());
    let version_dir = platform_dir.join("versions").join(&asset.sha256);
    std::fs::create_dir_all(&version_dir).expect("version dir");
    for member in &asset.members {
        let path = version_dir.join(&member.name);
        let mut file = std::fs::File::create(&path).expect("member file");
        if member.name == asset.executable {
            write!(
                file,
                "#!/bin/sh\n\
                 if [ -e \"{0}.dies\" ]; then rm \"{0}.dies\"; echo '{DYING_WORDS}' >&2; exit 1; fi\n\
                 FAKE_AGENT_NAME={ANTIGRAVITY_AGENT_NAME} FAKE_AGENT_VERSION=agy_acp_server_{ANTIGRAVITY_VERSION} \
                 FAKE_AGENT_LOG=\"{0}\" exec \"{1}\" \"$@\"\n",
                log.display(),
                agent.display()
            )
            .expect("write runtime script");
        }
        file.set_len(member.bytes).expect("member size");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }
    let pointer = serde_json::json!({ "version": release.version, "sha256": asset.sha256 });
    let marker = serde_json::json!({
        "version": release.version,
        "sha256": asset.sha256,
        "installedAt": "2026-12-12T00:00:00.000Z",
    });
    std::fs::write(version_dir.join(".install-complete.json"), marker.to_string()).expect("marker");
    std::fs::write(platform_dir.join("active.json"), pointer.to_string()).expect("pointer");
}

fn log_lines(log: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn logged(log: &Path, method: &str) -> Vec<serde_json::Value> {
    log_lines(log).into_iter().filter(|e| e.get("method").and_then(|m| m.as_str()) == Some(method)).collect()
}

#[test]
fn antigravity_chat_streams_asks_for_approval_and_stops_through_the_acp_harness() {
    let agent = fake_agent_bin();
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();

    let log = app.root().join("fake-acp-agent.log");
    let log_for_install = log.clone();
    let agent_for_install = agent.clone();
    let mut app = app.relaunch_with(move |profile| {
        install_fake_runtime(&profile.paths.user_data, &agent_for_install, &log_for_install)
    });

    // Installed but not signed in: the dialog offers Google sign-in; nothing starts the agent yet.
    let token = antigravity_token_path(&app.state().paths.user_data.join("acp").join("antigravity").join("state"));
    assert!(!token.exists());
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Providers);
    app.click_button("Connect another AI");
    app.click_key("chooser-advanced");
    app.click_button("Other setup methods");
    app.click_button("Google Antigravity");
    app.wait_until("Set up Google Antigravity dialog", |a| a.role("dialog", "Set up Google Antigravity").is_some());
    app.wait_until("Sign in with Google is enabled", |a| {
        a.button("Sign in with Google").is_some() && !a.is_disabled("button", "Sign in with Google")
    });
    assert!(log_lines(&log).is_empty(), "opening the dialog never launches the agent");
    assert!(app.opener.requests().is_empty());

    // An agent that dies at sign-in says why (#1216), with the address hidden.
    let dies = app.root().join("fake-acp-agent.log.dies");
    std::fs::write(&dies, "").expect("let the first start fail");
    app.click_button("Sign in with Google");
    app.wait_until("the sign-in names the cause of the crash", |a| {
        a.has_text_containing("The agent stopped unexpectedly (code 1). panic: no route to [redacted]")
    });
    assert!(!dies.exists() && log_lines(&log).is_empty());
    app.wait_until("sign-in can start again", |a| {
        a.button("Sign in with Google").is_some() && !a.is_disabled("button", "Sign in with Google")
    });

    // `Sign in with Google`: the agent's authorization URL is opened in the browser right away
    // (`ProviderAuthFlowCoordinator.notify`) and offered as "Open sign-in page".
    app.click_button("Sign in with Google");
    let mut auth_url = None;
    app.wait_until("the authorization URL opens in the browser", |a| {
        a.opener
            .requests()
            .iter()
            .any(|r| matches!(r, OpenRequest::Url(u) if u.starts_with("https://accounts.google.com/")))
    });
    for request in app.opener.requests() {
        if let OpenRequest::Url(url) = request {
            auth_url = Some(url);
        }
    }
    let auth_url = url::Url::parse(&auth_url.expect("auth url")).expect("valid auth url");
    app.wait_until("Open sign-in page link", |a| a.button("Open sign-in page").is_some());

    // The browser finishes Google's consent and redirects to the agent's loopback listener.
    let redirect = auth_url.query_pairs().find(|(k, _)| k == "redirect_uri").expect("redirect_uri").1.into_owned();
    let state = auth_url.query_pairs().find(|(k, _)| k == "state").expect("state").1.into_owned();
    let redirect = url::Url::parse(&redirect).expect("redirect url");
    let mut stream = std::net::TcpStream::connect((
        redirect.host_str().expect("loopback host"),
        redirect.port().expect("loopback port"),
    ))
    .expect("connect to the agent's redirect listener");
    write!(stream, "GET /?state={state}&code=4%2Fok HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .expect("redirect request");
    drop(std::io::Read::read_to_end(&mut stream, &mut Vec::new()));

    // Signed in: the agent's own token sits under the isolated profile and the catalog the
    // signed-in agent offers replaces the fallback models.
    app.wait_until("Antigravity is connected with its discovered catalog", |a| {
        a.state()
            .providers
            .list
            .iter()
            .any(|p| p.id == ANTIGRAVITY_PROVIDER_ID && p.has_key && p.models.iter().any(|m| m.starts_with("fake-")))
    });
    assert!(token.is_file(), "the agent saved its credential under Aiden's isolated profile");
    assert_eq!(logged(&log, "authenticate").len(), 1);
    // Pi's credential store holds only the marker (`commitCredential`), and the harness is a
    // provider of Pi's registry whose catalog is the discovered one.
    let services = app.state().services.provider_services.clone();
    let marker = services
        .pi_credentials
        .read(ANTIGRAVITY_PROVIDER_ID, None)
        .expect("read Pi's credential store")
        .expect("the sign-in stored Pi's marker credential");
    assert_eq!(marker.get("type").and_then(|v| v.as_str()), Some("oauth"));
    assert_eq!(marker.get("access").and_then(|v| v.as_str()), Some(aiden_acp::provider::ACP_MANAGED_CREDENTIAL));
    assert_eq!(marker.get("refresh").and_then(|v| v.as_str()), Some(aiden_acp::provider::ACP_MANAGED_CREDENTIAL));
    let registry_models: Vec<String> =
        services.pi_models.get_models(ANTIGRAVITY_PROVIDER_ID).into_iter().map(|m| m.id).collect();
    assert!(registry_models.iter().any(|m| m.starts_with("fake-")), "{registry_models:?}");
    let model = app
        .state()
        .providers
        .list
        .iter()
        .find(|p| p.id == ANTIGRAVITY_PROVIDER_ID)
        .and_then(|p| p.models.first().cloned())
        .expect("a discovered model");
    app.wait_until("the setup dialog closes", |a| a.role("dialog", "Set up Google Antigravity").is_none());
    app.click_button("Back to app");
    app.h.update(move |s, _| aiden_feature_models::ModelsHost::choose_model(s, ANTIGRAVITY_PROVIDER_ID, &model));
    app.pump();
    app.click_button("New chat in Aiden E2E workspace");
    app.pump();

    // 1. A plain turn streams the agent's reply into the transcript.
    app.send("echo:hello from the harness");
    app.wait_until("the agent's reply", |a| a.state().turns.live.is_empty() && a.has_text("hello from the harness"));
    let prompts = logged(&log, "prompt");
    assert_eq!(prompts.len(), 1, "one ACP prompt reached the agent: {prompts:?}");
    assert_eq!(prompts[0].get("text").and_then(|t| t.as_str()), Some("echo:hello from the harness"));
    let session_id = prompts[0].get("sessionId").cloned().expect("prompt session");
    let session = logged(&log, "newSession")
        .into_iter()
        .find(|e| e.get("sessionId") == Some(&session_id))
        .expect("the chat's ACP session");
    let cwd = session.get("cwd").and_then(|c| c.as_str()).expect("session cwd");
    assert_eq!(
        std::fs::canonicalize(cwd).expect("cwd"),
        std::fs::canonicalize(app.workspace_dir()).expect("workspace"),
        "the ACP session runs in the chat's workspace folder"
    );

    //    What Aiden notes after the person's message comes with it: the message stays the input, and no
    //    summary of earlier messages is announced (`acp/prompt.test.ts`).
    app.send("/visualize the weekly total");
    app.wait_until("the prompt with its note", |_| logged(&log, "prompt").len() == 2);
    let noted = logged(&log, "prompt").remove(1);
    let texts: Vec<&str> =
        noted.get("texts").and_then(|t| t.as_array()).into_iter().flatten().filter_map(|t| t.as_str()).collect();
    assert_eq!(noted.get("contextText"), Some(&serde_json::Value::Null), "{noted}");
    assert!(texts.len() == 2 && texts[0].contains("the weekly total") && texts[1].contains("/visualize"), "{noted}");
    app.wait_until("the noted turn ends", |a| a.state().turns.live.is_empty());

    //    An agent draws inline visuals through Aiden's own tools (`acp/generative-ui-bridge.test.ts`).
    app.send("bridge-draw:Harness revenue");
    app.wait_for_reply("drawn");
    let drawn = logged(&log, "bridgeDraw");
    assert_ne!(drawn[0].pointer("/result/isError").and_then(serde_json::Value::as_bool), Some(true), "{drawn:?}");
    app.wait_until("the agent's visual is in the chat", |a| {
        a.state().transcript_ui.html_frames.frames.values().any(|frame| frame.title == "Harness revenue")
    });

    // 2. The agent's permission request becomes a real desktop approval card; Allow lets the
    //    agent's confined write land in the workspace.
    let target = app.workspace_dir().join("notes.txt");
    std::fs::write(&target, "old line\n").expect("seed file");
    app.send(&format!("edit:{}", target.display()));
    app.wait_until("approval card", |a| a.button("Allow once").is_some());
    assert!(logged(&log, "permissionResult").is_empty(), "the agent waits for the person");
    app.click_button("Allow once");
    app.wait_for_reply("edit applied");
    assert_eq!(std::fs::read_to_string(&target).expect("edited file"), "new line\n");
    let results = logged(&log, "permissionResult");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].pointer("/outcome/outcome").and_then(|o| o.as_str()), Some("selected"));
    assert_eq!(results[0].pointer("/outcome/optionId").and_then(|o| o.as_str()), Some("allow"));

    // 3. Stop cancels the live ACP turn: the agent receives `session/cancel` and the turn settles.
    app.send("slow");
    app.wait_until("the agent is working", |a| {
        a.has_text_containing("working") && a.button("Stop generating").is_some()
    });
    app.click_button("Stop generating");
    app.wait_until("stop settled", |a| a.button("Stop generating").is_none() && a.state().turns.live.is_empty());
    app.wait_until("the agent saw the cancel", |_| !logged(&log, "cancel").is_empty());

    // 4. The agent hangs up on its own call of an Aiden tool while the approval card waits (#1210):
    //    the card goes with the call, the chat it would have started never exists, and work goes on.
    let gone = app.root().join("agent-gone");
    let call = serde_json::json!({
        "name": "aiden_child_chats",
        "arguments": { "action": "start", "chats": [{ "title": "Never started", "task": "echo:from the child" }] },
        "until": gone,
    });
    let cancels = logged(&log, "cancel").len();
    app.send(&format!("bridge-disconnect:{call}"));
    app.wait_until("the bridged tool's approval card", |a| a.button("Allow once").is_some());
    assert_eq!(logged(&log, "cancel").len(), cancels, "the agent still waits for the person");
    std::fs::write(&gone, "").expect("tell the agent to hang up");
    app.wait_until("the card leaves with the agent's call", |a| a.button("Allow once").is_none());
    app.wait_until("the turn settles", |a| a.button("Stop generating").is_none() && a.state().turns.live.is_empty());
    assert_eq!(logged(&log, "bridgeDisconnected").len(), 1);
    app.wait_until("the agent hears that its turn ended", |_| logged(&log, "cancel").len() > cancels);
    assert_eq!(logged(&log, "cancel").len(), cancels + 1, "Aiden ended the agent's orphaned turn");
    assert_eq!(app.state().services.chats.list(None).expect("chats").len(), 1, "a dropped call never acts");

    // 5. An agent that dies says why (#1216): the cause in its last error output picks the card's
    //    text, which stays one of Aiden's own (`providerFailurePresentation`).
    app.send("crash:proxyconnect tcp: dial tcp 127.0.0.1:3128: connect: connection refused");
    app.wait_until("the crash is a connection problem, not an unknown one", |a| {
        a.has_text_containing("reach the model provider") && a.state().turns.live.is_empty()
    });
    app.send("echo:back online");
    app.wait_for_reply("back online");

    // 6. Quit stops every agent process (`AntigravityService.shutdown`), and the next launch
    //    restores the discovered catalog from Pi's models store without starting the agent.
    let pids: Vec<i64> = logged(&log, "initialize").iter().filter_map(|e| e.get("pid")?.as_i64()).collect();
    assert!(!pids.is_empty());
    let launches = pids.len();
    let mut app = app.relaunch();
    for pid in pids {
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        assert!(!alive, "quitting Aiden stopped the agent process {pid}");
    }
    app.wait_until("the discovered catalog survives a relaunch", |a| {
        a.state()
            .providers
            .list
            .iter()
            .any(|p| p.id == ANTIGRAVITY_PROVIDER_ID && p.has_key && p.models.iter().any(|m| m.starts_with("fake-")))
    });
    assert_eq!(logged(&log, "initialize").len(), launches, "launch never starts the agent");
}

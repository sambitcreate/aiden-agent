mod controller;
mod credentials;
mod desktop_session;
mod host;
mod idempotency;
mod local_setup;
mod remote;
mod theme;
mod ui;

use rune::{AppSpec, Cx, El};
use ui::*;

fn fixture_chat(s: &mut UiState) {
    s.host_mode = Some(HostMode::Remote);
    s.connected = true;
    s.host_name = "Studio Mac · Preview fixture".into();
    s.status = "Ready".into();
    s.workspaces = vec![WorkspaceRow {
        id: "workspace_preview".into(),
        name: "Aiden".into(),
        path: "Ask before changing files".into(),
    }];
    s.selected_workspace = Some("workspace_preview".into());
    s.models = vec![ModelRow {
        id: "preview-model".into(),
        name: "Configured model".into(),
        provider: "Aiden host".into(),
    }];
    s.selected_model = Some("preview-model".into());
    s.chats = vec![
        ChatRow {
            id: "chat_preview".into(),
            title: "A native workspace for Aiden".into(),
            subtitle: "Today".into(),
            running: false,
        },
        ChatRow {
            id: "chat_notes".into(),
            title: "Review the connection flow".into(),
            subtitle: "Yesterday".into(),
            running: false,
        },
    ];
    s.selected_chat = Some("chat_preview".into());
    s.messages=vec![MessageRow{id:"m1".into(),role:"user".into(),text:"What can I do in this native preview?".into(),streaming:false},MessageRow{id:"m2".into(),role:"assistant".into(),text:"Your work stays on your **Aiden host**. This Mac gives you a native place to read and continue it.\n\n- Open a workspace and continue a conversation.\n- Choose a configured model and watch its reply arrive.\n- Review tool requests and stop a running response.\n\n```rust\nlet client = Aiden::connect(host);\nclient.continue_conversation();\n```\n\nBrowser, terminal, attachments, and voice remain available in Aiden Agent.".into(),streaming:false}];
}
fn fixture_streaming(s: &mut UiState) {
    fixture_chat(s);
    s.busy = true;
    s.status = "Reading the workspace…".into();
    s.messages.push(MessageRow {
        id: "live-assistant".into(),
        role: "assistant".into(),
        text: "I’m checking the connection lifecycle and how requests recover after".into(),
        streaming: true,
    });
}
fn fixture_approval(s: &mut UiState) {
    fixture_chat(s);
    s.busy = true;
    s.status = "Waiting for your approval".into();
    s.approvals.push(ApprovalRow{id:"approval_preview".into(),tool:"Read workspace files".into(),description:"Read the selected project’s documentation to answer your question.".into(),detail:Some("Allow once applies only to this request. Your host enforces the workspace’s permissions.".into()),busy:false,can_allow:true});
}
fn fixture_error(s: &mut UiState) {
    fixture_chat(s);
    s.error = Some(
        "The host is offline. Reconnect with Refresh when it is available. No message was resent."
            .into(),
    );
    s.status = "Connection needs attention".into();
    s.draft
        .replace_text("Continue reviewing the connection flow.");
}
fn fixture_local(s: &mut UiState) {
    s.host_mode = Some(HostMode::Local);
    s.local_host = LocalHostState {
        phase: LocalHostPhase::Ready,
        owned: true,
        status: "Aiden is running on this Mac".into(),
        providers: vec![LocalProviderRow {
            id: "openai".into(),
            label: "OpenAI".into(),
            supports_api_key: true,
            supports_oauth: true,
            configured: false,
        }],
        ..Default::default()
    };
    s.selected_local_provider = Some("openai".into());
}
fn fixture_local_auth(s: &mut UiState) {
    fixture_local(s);
    s.local_host.operation = LocalOperation::Authenticating;
    s.auth_flow = Some(LocalAuthFlow {
        flow_id: "preview".into(),
        provider_id: "openai".into(),
        auth_type: "api_key".into(),
    });
    s.set_local_auth_prompt(Some(LocalAuthPrompt {
        prompt_id: "preview-key".into(),
        message: "Enter your provider API key".into(),
        secret: true,
        options: vec![],
    }));
}
fn view(s: &UiState, cx: &mut Cx<UiState>) -> El {
    ui::view(s, cx)
}
fn init() -> UiState {
    let mut s = UiState::default();
    s.reduced_motion = std::env::args().any(|a| a == "--reduced-motion");
    s
}
fn on_key(s: &mut UiState, event: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if s.conversation_interactive()
        && controller::question_ui_enabled()
        && ui::question::unfocused_key(s, event, tx)
    {
        return true;
    }
    if event.mods.cmd
        && event.key == rune::Key::Enter
        && s.conversation_interactive()
        && s.can_send()
    {
        s.dispatch(UiAction::Send);
        true
    } else if event.is_command('n') && s.conversation_interactive() && !s.busy {
        s.dispatch(UiAction::NewChat);
        true
    } else if event.is_command('r') && s.conversation_interactive() && !s.loading {
        s.dispatch(UiAction::Refresh);
        true
    } else {
        false
    }
}
fn verify_fixture(path: &str) -> Result<(), String> {
    let payload =
        std::fs::read_to_string(path).map_err(|_| "Could not read fixture pairing payload.")?;
    let (connection, token) = remote::Client::pair(
        remote::PairInput::Payload(payload),
        "Aiden Rune transport verification",
    )
    .map_err(|e| e.to_string())?;
    let client = remote::Client::new(connection, token).map_err(|e| e.to_string())?;
    client.server().map_err(|e| e.to_string())?;
    let workspaces = client.workspaces().map_err(|e| e.to_string())?;
    let workspace = workspaces.first().ok_or("Fixture has no workspace.")?;
    let providers = client.models().map_err(|e| e.to_string())?;
    let provider = providers.first().ok_or("Fixture has no provider.")?;
    let model = provider.models.first().ok_or("Fixture has no model.")?;
    client.chats(&workspace.id).map_err(|e| e.to_string())?;
    let chat = client
        .create_chat(
            &workspace.id,
            Some(&provider.id),
            Some(&model.id),
            &uuid::Uuid::new_v4().to_string(),
        )
        .map_err(|e| e.to_string())?;
    let receipt = client
        .start_turn(
            &chat.id,
            "Verify the native client transport.",
            Some(&provider.id),
            Some(&model.id),
            &uuid::Uuid::new_v4().to_string(),
        )
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    let mut approved = false;
    let mut terminal = false;
    let mut callback_error = None;
    client
        .stream_events(&receipt.stream_id, 0, |event| {
            if event.type_ == "text_delta" {
                text.push_str(event.payload["text"].as_str().unwrap_or(""));
            }
            if event.type_ == "approval_required" {
                match client.respond_approval(
                    event.payload["approvalId"].as_str().unwrap_or(""),
                    "allow",
                    &uuid::Uuid::new_v4().to_string(),
                ) {
                    Ok(_) => approved = true,
                    Err(e) => {
                        callback_error = Some(e.to_string());
                        return false;
                    }
                }
            }
            terminal |= event.terminal;
            true
        })
        .map_err(|e| e.to_string())?;
    if let Some(e) = callback_error {
        return Err(e);
    }
    if !terminal || !approved || text.is_empty() {
        return Err("Fixture did not complete streaming and approval.".into());
    }
    let second = client
        .start_turn(
            &chat.id,
            "Verify cancellation.",
            Some(&provider.id),
            Some(&model.id),
            &uuid::Uuid::new_v4().to_string(),
        )
        .map_err(|e| e.to_string())?;
    let mut cancelled = false;
    let mut requested = false;
    let mut stop_error = None;
    client
        .stream_events(&second.stream_id, 0, |event| {
            if event.type_ == "text_delta" && !requested {
                requested = true;
                if let Err(e) =
                    client.cancel_stream(&second.stream_id, &uuid::Uuid::new_v4().to_string())
                {
                    stop_error = Some(e.to_string());
                    return false;
                }
            }
            cancelled |= event.type_ == "cancelled" && event.terminal;
            true
        })
        .map_err(|e| e.to_string())?;
    if let Some(e) = stop_error {
        return Err(e);
    }
    if !requested || !cancelled {
        return Err("The active run did not acknowledge cancellation.".into());
    }
    let history = client.chat(&chat.id).map_err(|e| e.to_string())?;
    if !history
        .messages
        .iter()
        .any(|m| m.role == "assistant" && m.text == text)
    {
        return Err("Saved history does not match the streamed reply.".into());
    }
    println!(
        "Verified secure pairing, catalog, chats, streaming, approval, stop endpoint and saved history."
    );
    Ok(())
}
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--verify-managed-setup") {
        let result = args
            .get(i + 1)
            .ok_or_else(|| "An isolated managed-setup fixture is required.".to_string())
            .and_then(|p| controller::verify_managed_setup_fixture(p));
        if let Err(error) = result {
            eprintln!("Managed setup verification failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--verify-managed-question") {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Fixture {
            connection: remote::Connection,
            credential: String,
            workspace_id: String,
        }
        let result = (|| -> Result<(), String> {
            let path = args
                .get(i + 1)
                .ok_or("A private managed-host fixture file is required.")?;
            let data = std::fs::read_to_string(path)
                .map_err(|_| "Could not read the private managed-host fixture.")?;
            let mut fixture: Fixture =
                serde_json::from_str(&data).map_err(|_| "Invalid managed-host fixture.")?;
            let client =
                remote::Client::new(fixture.connection.clone(), fixture.credential.clone())
                    .map_err(|e| e.to_string())?;
            fixture.connection.capabilities =
                client.server().map_err(|e| e.to_string())?.capabilities;
            controller::verify_managed_question_fixture(
                remote::Client::new(fixture.connection, fixture.credential)
                    .map_err(|e| e.to_string())?,
                fixture.workspace_id,
            )
        })();
        if let Err(error) = result {
            eprintln!("Managed question verification failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--verify-controller") {
        let result = (|| -> Result<(), String> {
            let path = args
                .get(i + 1)
                .ok_or("A fixture pairing file is required.")?;
            let payload = std::fs::read_to_string(path)
                .map_err(|_| "Could not read fixture pairing payload.")?;
            let (mut connection, token) = remote::Client::pair(
                remote::PairInput::Payload(payload),
                "Aiden Rune coordinator verification",
            )
            .map_err(|e| e.to_string())?;
            let client = remote::Client::new(connection.clone(), token.clone())
                .map_err(|e| e.to_string())?;
            connection.capabilities = client.server().map_err(|e| e.to_string())?.capabilities;
            controller::verify_fixture(
                remote::Client::new(connection, token).map_err(|e| e.to_string())?,
            )
        })();
        if let Err(e) = result {
            eprintln!("Coordinator verification failed: {e}");
            std::process::exit(1);
        }
        return;
    }
    if let Some(i) = args.iter().position(|a| a == "--verify-fixture") {
        let result = args
            .get(i + 1)
            .ok_or_else(|| "A fixture pairing file is required.".to_string())
            .and_then(|p| verify_fixture(p));
        if let Err(e) = result {
            eprintln!("Transport verification failed: {e}");
            std::process::exit(1);
        }
        return;
    }
    if args.iter().any(|a| a == "--version") {
        println!("Aiden Rune 0.2.0");
        return;
    }
    let args: Vec<String> = args
        .into_iter()
        .skip(1)
        .filter(|a| a != "--reduced-motion")
        .collect();
    rune::App::new(app_spec(&args)).args(args).run();
    controller::shutdown();
}

fn app_spec(args: &[String]) -> AppSpec<UiState> {
    // Use Rune's own mode parser so new headless flags cannot accidentally restore credentials.
    let mode = rune::tooling::Args::parse_from(args.to_vec());
    let fixture = mode.headless() || mode.scene.is_some();
    AppSpec {
        min_size: Some((680.0, 560.0)),
        scenes: &[
            ("choice", |_| {}),
            ("connect", |s| s.host_mode = Some(HostMode::Remote)),
            ("local", fixture_local),
            ("local-auth", fixture_local_auth),
            ("chat", fixture_chat),
            ("streaming", fixture_streaming),
            ("approval", fixture_approval),
            ("error", fixture_error),
        ],
        setup: if fixture {
            None
        } else {
            Some(controller::setup)
        },
        poll: if fixture {
            None
        } else {
            Some(controller::poll)
        },
        on_key: Some(on_key),
        families: ("-apple-system, BlinkMacSystemFont, Inter", "ui-monospace"),
        ..AppSpec::new("Aiden Rune", (1200.0, 800.0), init, view)
    }
}

#[cfg(test)]
mod launch_tests {
    use super::*;
    #[test]
    fn tooling_launches_have_no_profile_or_network_hooks() {
        for flags in [
            vec!["--script", "fixture.json", "--duration", "1"],
            vec!["--trace", "trace.json"],
            vec!["--list-scenes"],
            vec!["--list-windows"],
            vec!["--first-pixels"],
            vec!["--scene", "chat", "--native"],
            vec!["--snap", "screen.png"],
        ] {
            let args: Vec<String> = flags.into_iter().map(String::from).collect();
            let spec = app_spec(&args);
            assert!(
                spec.setup.is_none(),
                "tooling must not restore profile: {args:?}"
            );
            assert!(
                spec.poll.is_none(),
                "tooling must not process host actions: {args:?}"
            );
        }
        let native = app_spec(&[]);
        assert!(native.setup.is_some());
        assert!(native.poll.is_some());
    }
}

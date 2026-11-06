//! Offline Round 0 comparison. Imports production presentation, never the coordinator.
#![allow(dead_code)]
#[path = "../src/theme.rs"]
mod theme;
#[path = "../src/ui.rs"]
mod ui;

// One existing production UI test feeds real wire events through the coordinator.
// Keep that test available under `cargo test --all-targets`; these modules are
// absent from the normal offline fixture executable.
#[cfg(test)]
#[path = "../src/controller.rs"]
mod controller;
#[cfg(test)]
#[path = "../src/credentials.rs"]
mod credentials;
#[cfg(test)]
#[path = "../src/host.rs"]
mod host;
#[cfg(test)]
#[path = "../src/idempotency.rs"]
mod idempotency;
#[cfg(test)]
#[path = "../src/remote.rs"]
mod remote;

use rune::{AppSpec, Cx, El};
use serde::Deserialize;
use ui::*;

#[derive(Deserialize)]
struct Fixture {
    workspace: String,
    model: String,
    provider: String,
    prompt: String,
    title: String,
    reply: String,
    draft: String,
}

fn chat(s: &mut UiState) {
    let f: Fixture = serde_json::from_str(include_str!("../tests/ui-parity/core.json")).unwrap();
    s.host_mode = Some(HostMode::Remote);
    s.connected = true;
    s.host_name = "Comparison fixture".into();
    s.status = "Ready".into();
    s.workspaces = vec![WorkspaceRow {
        id: "fixture-workspace".into(),
        name: f.workspace,
        path: String::new(),
    }];
    s.selected_workspace = Some("fixture-workspace".into());
    s.models = vec![ModelRow {
        id: "fixture-model".into(),
        name: f.model,
        provider: f.provider,
    }];
    s.selected_model = Some("fixture-model".into());
    s.chats = vec![ChatRow {
        id: "fixture-chat".into(),
        title: f.title,
        subtitle: "Today".into(),
        running: false,
    }];
    s.selected_chat = Some("fixture-chat".into());
    s.messages = vec![
        MessageRow {
            id: "fixture-user".into(),
            role: "user".into(),
            text: f.prompt,
            streaming: false,
        },
        MessageRow {
            id: "fixture-assistant".into(),
            role: "assistant".into(),
            text: f.reply,
            streaming: false,
        },
    ];
    s.draft.replace_text(&f.draft);
}

fn providers(s: &mut UiState) {
    s.host_mode = Some(HostMode::Local);
    s.local_host = LocalHostState {
        phase: LocalHostPhase::Ready,
        owned: true,
        status: "Comparison fixture, no server started".into(),
        providers: vec![LocalProviderRow {
            id: "custom:lmstudio".into(),
            label: "LM Studio".into(),
            configured: true,
            supports_api_key: false,
            supports_oauth: false,
        }],
        ..Default::default()
    };
    s.selected_local_provider = Some("custom:lmstudio".into());
}

fn init() -> UiState {
    let mut s = UiState::default();
    s.reduced_motion = std::env::args().any(|a| a == "--reduced-motion");
    s
}

fn view(s: &UiState, cx: &mut Cx<UiState>) -> El {
    ui::view(s, cx)
}

fn main() {
    let args: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| a != "--reduced-motion")
        .collect();
    rune::App::new(AppSpec {
        min_size: Some((680.0, 560.0)),
        scenes: &[
            ("onboarding", |_| {}),
            ("providers", providers),
            ("chat", chat),
        ],
        families: ("-apple-system, BlinkMacSystemFont, Inter", "ui-monospace"),
        ..AppSpec::new("Aiden UI comparison fixture", (1200.0, 800.0), init, view)
    })
    .args(args)
    .run();
}

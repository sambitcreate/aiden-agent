//! Offline Round 0 comparison. Imports production presentation, never the coordinator.
#![allow(dead_code)]
#[path = "../src/theme.rs"]
mod theme;
#[path = "../src/ui.rs"]
mod ui;

#[cfg(test)]
#[path = "../src/app_shortcuts.rs"]
mod app_shortcuts;
#[cfg(test)]
use app_shortcuts::on_key;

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
#[path = "../src/desktop_session.rs"]
mod desktop_session;
#[cfg(test)]
#[path = "../src/host.rs"]
mod host;
#[cfg(test)]
#[path = "../src/idempotency.rs"]
mod idempotency;
#[cfg(test)]
#[path = "../src/local_setup.rs"]
mod local_setup;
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

fn desktop_starting(s: &mut UiState) {
    s.desktop_mode = true;
    s.host_mode = Some(HostMode::Local);
    s.local_host.phase = LocalHostPhase::Starting;
    s.local_host.owned = true;
}

fn desktop_failed(s: &mut UiState) {
    desktop_starting(s);
    s.local_host.phase = LocalHostPhase::Failed;
    s.local_host.owned = false;
}

fn desktop_stopped(s: &mut UiState) {
    desktop_failed(s);
    s.local_host.phase = LocalHostPhase::Stopped;
}

fn desktop_welcome(s: &mut UiState) {
    desktop_starting(s);
    s.local_host.phase = LocalHostPhase::Ready;
    s.connected = true;
    s.host_name = "Aiden".into();
    s.status = "Ready".into();
    assert!(s.show_desktop_conversations());
}

fn desktop_project(s: &mut UiState) {
    chat(s);
    desktop_welcome(s);
    s.messages.clear();
    s.chats.clear();
    s.selected_chat = None;
    s.draft.replace_text("");
    s.workspaces[0].path = "/fixture/aiden-project".into();
}

fn desktop_model_missing(s: &mut UiState) {
    desktop_project(s);
    s.models.clear();
    s.selected_model = None;
    s.draft
        .replace_text("Keep this draft while choosing a model.");
}

// Open overlays through their real presentation controls, not copied private flags.
fn desktop_press(s: &mut UiState, key: &str) {
    let mut rt = rune::Runtime::new(
        std::mem::take(s),
        view,
        (1200.0, 800.0),
        rune::Env::new(false, 1.0),
    );
    rt.frame(0.0);
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(0.3);
    let (x, y) = rt.find(key).expect("desktop fixture control exists");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
    *s = std::mem::take(&mut rt.state);
}

fn desktop_workspaces(s: &mut UiState) {
    desktop_project(s);
    s.workspaces.push(WorkspaceRow {
        id: "fixture-second-workspace".into(),
        name: "Design notes".into(),
        path: "/fixture/design-notes".into(),
    });
    desktop_press(s, "desktop-workspaces");
}

fn desktop_settings(s: &mut UiState) {
    desktop_project(s);
    desktop_press(s, "host-settings");
}

fn desktop_reopened(s: &mut UiState) {
    chat(s);
    desktop_welcome(s);
    s.workspaces[0].path = "/fixture/aiden-project".into();
}

fn onboarding_state(
    s: &mut UiState,
    step: OnboardingStep,
    name: &str,
    busy: OnboardingBusy,
    error: Option<&str>,
    skipped: bool,
) {
    s.host_mode = Some(HostMode::Local);
    s.local_host.phase = LocalHostPhase::Ready;
    s.local_host.providers = vec![
        LocalProviderRow {
            id: "openai-codex".into(),
            label: "ChatGPT".into(),
            supports_oauth: true,
            ..Default::default()
        },
        LocalProviderRow {
            id: "openai".into(),
            label: "OpenAI".into(),
            supports_api_key: true,
            ..Default::default()
        },
        LocalProviderRow {
            id: "anthropic".into(),
            label: "Anthropic".into(),
            supports_api_key: true,
            ..Default::default()
        },
        LocalProviderRow {
            id: "lmstudio".into(),
            label: "LM Studio".into(),
            configured: true,
            ..Default::default()
        },
    ];
    s.onboarding = Some(OnboardingPresentation::new(OnboardingSnapshot {
        binding: "offline-fixture:1".into(),
        revision: if busy == OnboardingBusy::Loading {
            String::new()
        } else {
            "fixture:1".into()
        },
        step,
        profile_name: name.into(),
        profile_ready: step != OnboardingStep::Profile,
        provider_ready: step == OnboardingStep::Tour && !skipped,
        selected_provider_id: Some("openai-codex".into()),
        usable_provider_ids: vec!["lmstudio".into()],
        provider_skipped: skipped,
        requires_reload: false,
        busy,
        error: error.map(str::to_owned),
    }));
}
fn onboarding_profile(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Profile,
        "",
        OnboardingBusy::Idle,
        None,
        false,
    );
}
fn onboarding_profile_filled(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Profile,
        "Avery",
        OnboardingBusy::Idle,
        None,
        false,
    );
}
fn onboarding_profile_saving(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Profile,
        "Avery",
        OnboardingBusy::SavingProfile,
        None,
        false,
    );
}
fn onboarding_profile_error(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Profile,
        "Avery",
        OnboardingBusy::Idle,
        Some("Could not save your profile. Try again."),
        false,
    );
}
fn onboarding_loading(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Profile,
        "",
        OnboardingBusy::Loading,
        None,
        false,
    );
}
fn onboarding_provider(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Provider,
        "Avery",
        OnboardingBusy::Idle,
        None,
        false,
    );
}
fn onboarding_provider_error(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Provider,
        "Avery",
        OnboardingBusy::Idle,
        Some("No chat models are available. Load a model, then try again."),
        false,
    );
}
fn onboarding_auth(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Provider,
        "Avery",
        OnboardingBusy::ConnectingProvider,
        None,
        false,
    );
    s.auth_flow = Some(LocalAuthFlow {
        flow_id: "offline-flow".into(),
        provider_id: "openai".into(),
        auth_type: "api_key".into(),
    });
    s.auth_prompt = Some(LocalAuthPrompt {
        prompt_id: "offline-prompt".into(),
        message: "Enter your API key".into(),
        secret: true,
        options: vec![],
    });
}
fn onboarding_tour(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Tour,
        "Avery",
        OnboardingBusy::Idle,
        None,
        false,
    );
}
fn onboarding_tour_skipped(s: &mut UiState) {
    onboarding_state(
        s,
        OnboardingStep::Tour,
        "Avery",
        OnboardingBusy::Idle,
        None,
        true,
    );
}

fn questions(s: &mut UiState) {
    chat(s);
    s.draft.replace_text("");
    s.messages.push(MessageRow {
        id: "fixture-question-user".into(),
        role: "user".into(),
        text: "Choose the prototype review approach.".into(),
        streaming: false,
    });
    s.set_pending_question(
        Some(QuestionPrompt {
            binding: "synthetic-host-activation-1".into(),
            prompt_id: "q-synthetic-questionnaire".into(),
            expires_at: None,
            questions: vec![
                QuestionSpec {
                    header: "Approach".into(),
                    question: "Which approach should we use?".into(),
                    multi_select: false,
                    options: vec![
                        QuestionOption {
                            label: "Small change (Recommended)".into(),
                            description: "Keep the existing flow and improve one step.".into(),
                        },
                        QuestionOption {
                            label: "Explore first".into(),
                            description: "Compare alternatives before making a change.".into(),
                        },
                    ],
                },
                QuestionSpec {
                    header: "Checks".into(),
                    question: "Which checks should we include?".into(),
                    multi_select: true,
                    options: vec![
                        QuestionOption {
                            label: "Keyboard (Recommended)".into(),
                            description: "Exercise focus and shortcuts.".into(),
                        },
                        QuestionOption {
                            label: "Layout (Recommended)".into(),
                            description: "Check the minimum window.".into(),
                        },
                    ],
                },
            ],
        }),
        QuestionDisplayState::Ready,
    )
    .unwrap();
}
fn questions_expired(s: &mut UiState) {
    questions(s);
    s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Expired;
}
fn questions_unknown(s: &mut UiState) {
    questions(s);
    s.pending_question.as_mut().unwrap().display = QuestionDisplayState::Unknown;
}

fn recap_answered(s: &mut UiState) {
    chat(s);
    s.set_question_recaps(vec![QuestionRecapRow {
        id: "synthetic-settled-step".into(),
        after_message_id: "fixture-assistant".into(),
        recap: QuestionRecap {
            outcome: QuestionRecapOutcome::Answered,
            items: vec![
                QuestionRecapItem {
                    header: "Format".into(),
                    question: "Which format should we use?".into(),
                    answer: QuestionRecapAnswer::Option("Plain text".into()),
                },
                QuestionRecapItem {
                    header: "Checks".into(),
                    question: "Which checks should run?".into(),
                    answer: QuestionRecapAnswer::Multi(vec!["Keyboard".into(), "Layout".into()]),
                },
                QuestionRecapItem {
                    header: "Guidance".into(),
                    question: "Any extra guidance?".into(),
                    answer: QuestionRecapAnswer::Custom(
                        "Keep it small.\nPreserve the existing flow.".into(),
                    ),
                },
                QuestionRecapItem {
                    header: "Optional".into(),
                    question: "Anything else?".into(),
                    answer: QuestionRecapAnswer::Skipped,
                },
            ],
        },
    }])
    .unwrap();
}
fn recap_dismissed(s: &mut UiState) {
    recap_answered(s);
    let mut rows = s.question_recaps.clone();
    rows[0].recap.outcome = QuestionRecapOutcome::Dismissed;
    for item in &mut rows[0].recap.items {
        item.answer = QuestionRecapAnswer::Skipped;
    }
    s.set_question_recaps(rows).unwrap();
}
fn recap_expired(s: &mut UiState) {
    recap_dismissed(s);
    let mut rows = s.question_recaps.clone();
    rows[0].recap.outcome = QuestionRecapOutcome::Expired;
    s.set_question_recaps(rows).unwrap();
}
fn recap_long(s: &mut UiState) {
    recap_answered(s);
    let mut rows = s.question_recaps.clone();
    rows[0].recap.items.truncate(1);
    rows[0].recap.items[0].question = "A long wrapping question. ".repeat(35);
    rows[0].recap.items[0].answer =
        QuestionRecapAnswer::Custom("A long answer with 日本語 and 🦀. ".repeat(30));
    s.set_question_recaps(rows).unwrap();
}

fn init() -> UiState {
    ui::onboarding::prepare_assets().expect("bundled Aiden brand decodes for offline fixtures");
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
        on_key: Some(ui::question::unfocused_key),
        scenes: &[
            ("desktop-starting", desktop_starting),
            ("desktop-failed", desktop_failed),
            ("desktop-stopped", desktop_stopped),
            ("desktop-welcome", desktop_welcome),
            ("desktop-project", desktop_project),
            ("desktop-model-missing", desktop_model_missing),
            ("desktop-workspaces", desktop_workspaces),
            ("desktop-settings", desktop_settings),
            ("desktop-reopened", desktop_reopened),
            ("onboarding", |_| {}),
            ("onboarding-profile", onboarding_profile),
            ("onboarding-profile-filled", onboarding_profile_filled),
            ("onboarding-profile-saving", onboarding_profile_saving),
            ("onboarding-profile-error", onboarding_profile_error),
            ("onboarding-loading", onboarding_loading),
            ("onboarding-provider", onboarding_provider),
            ("onboarding-provider-error", onboarding_provider_error),
            ("onboarding-auth", onboarding_auth),
            ("onboarding-tour", onboarding_tour),
            ("onboarding-tour-skipped", onboarding_tour_skipped),
            ("providers", providers),
            ("chat", chat),
            ("questions", questions),
            ("questions-expired", questions_expired),
            ("questions-unknown", questions_unknown),
            ("recap-answered", recap_answered),
            ("recap-dismissed", recap_dismissed),
            ("recap-expired", recap_expired),
            ("recap-long", recap_long),
        ],
        families: ("-apple-system, BlinkMacSystemFont, Inter", "ui-monospace"),
        ..AppSpec::new("Aiden UI comparison fixture", (1200.0, 800.0), init, view)
    })
    .args(args)
    .run();
}

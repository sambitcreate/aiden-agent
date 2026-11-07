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
            ("onboarding", |_| {}),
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

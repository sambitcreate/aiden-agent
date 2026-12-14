//! port-of: main/services/acp/generation-host.test.ts

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use aiden_acp::client_files::{AcpRoot, AcpRootIdentity};
use aiden_acp::generation_host::{
    AcpGenerationHost, AcpGenerationHostOptions, CanHostAcpHarnessInput, GenerationApprovalPort,
    GenerationApprovalPrompt, GenerationApprovalScope, GenerationQuestionPort, GenerationToolApprovalOutcome,
    ProducedFileRecord, can_host_acp_harness, create_acp_generation_host, question_for,
};
use aiden_acp::harness::{AcpHostPermission, AcpQuestion, AcpQuestionOption};
use aiden_acp::host::{
    AcpActivityTerminalStatus, AcpApprovalKind, AcpApprovalOutcome, AcpApprovalRequest, AcpTurnHost,
};
use aiden_composer_core::ask_user_question::{
    AskUserQuestion, AskUserQuestionAnswer, AskUserQuestionResponse, parse_ask_user_question_prompt,
};
use aiden_generation_core::recaps::parse_produced_file;
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::{Object as Map, Value, json};
use aiden_pi_ai::Tool;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

struct RecordingApprovals {
    prompts: Arc<Mutex<Vec<GenerationApprovalPrompt>>>,
    outcome: GenerationToolApprovalOutcome,
    scope: Option<GenerationApprovalScope>,
}

#[async_trait]
impl GenerationApprovalPort for RecordingApprovals {
    async fn request_approval(
        &self,
        prompt: GenerationApprovalPrompt,
        _cancel: CancellationToken,
    ) -> GenerationToolApprovalOutcome {
        self.prompts.lock().unwrap().push(prompt);
        self.outcome
    }

    fn take_approval_scope(&self, _stream_id: &str, _public_tool_call_id: &str) -> Option<GenerationApprovalScope> {
        self.scope
    }
}

struct FixedQuestions(AskUserQuestionResponse);

#[async_trait]
impl GenerationQuestionPort for FixedQuestions {
    async fn request_question(
        &self,
        _tool_call_id: &str,
        _questions: Vec<AskUserQuestion>,
        _cancel: CancellationToken,
    ) -> AskUserQuestionResponse {
        self.0.clone()
    }
}

#[allow(clippy::too_many_arguments)]
fn setup(
    outcome: GenerationToolApprovalOutcome,
    scope: Option<GenerationApprovalScope>,
    stopped_by_user: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    questions: Option<Arc<dyn GenerationQuestionPort>>,
    folder_path: Option<String>,
    folder_identity: Option<AcpRootIdentity>,
    permission: Arc<dyn Fn() -> AcpHostPermission + Send + Sync>,
    on_file_write: Option<Arc<dyn Fn(ProducedFileRecord) + Send + Sync>>,
) -> (
    Arc<AcpGenerationHost>,
    Arc<Mutex<Vec<GenerationApprovalPrompt>>>,
    Arc<Mutex<GenerationTimelineProjector>>,
    Arc<Mutex<Option<Value>>>,
) {
    let latest: Arc<Mutex<Option<Value>>> = Arc::new(Mutex::new(None));
    let latest_cb = Arc::clone(&latest);
    let clock_val = Arc::new(std::sync::atomic::AtomicU64::new(1_000));
    let projector = Arc::new(Mutex::new(GenerationTimelineProjector::new(
        "stream-1",
        Box::new(move |snap| {
            *latest_cb.lock().unwrap() = Some(snap.clone());
        }),
        Box::new(move || clock_val.fetch_add(1, Ordering::SeqCst) as f64),
    )));
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let approvals = Arc::new(RecordingApprovals { prompts: Arc::clone(&prompts), outcome, scope });
    let host = create_acp_generation_host(AcpGenerationHostOptions {
        chat_id: "chat-1".into(),
        stream_id: "stream-1".into(),
        label: "Google Antigravity".into(),
        folder_path,
        folder_identity,
        scratch_dir: "/scratch".into(),
        permission,
        timeline: Arc::clone(&projector) as Arc<dyn aiden_acp::generation_host::GenerationTimelinePort>,
        stopped_by_user,
        approvals,
        questions,
        on_file_write,
        clock: None,
    });
    (host, prompts, projector, latest)
}

fn default_setup(
    outcome: GenerationToolApprovalOutcome,
    scope: Option<GenerationApprovalScope>,
) -> (
    Arc<AcpGenerationHost>,
    Arc<Mutex<Vec<GenerationApprovalPrompt>>>,
    Arc<Mutex<GenerationTimelineProjector>>,
    Arc<Mutex<Option<Value>>>,
) {
    setup(
        outcome,
        scope,
        None,
        None,
        Some("/work/project".into()),
        Some(AcpRootIdentity { path: "/work/project".into(), device: "1".into(), inode: "2".into() }),
        Arc::new(|| AcpHostPermission::Ask),
        None,
    )
}

/// ts: native activity becomes labelled, persisted timeline steps
#[test]
fn native_activity_becomes_labelled_persisted_timeline_steps() {
    let (host, _, _, latest) = default_setup(GenerationToolApprovalOutcome::Allowed, None);
    let mut a1 = Map::new();
    a1.insert("path", json!("src/app.ts"));
    host.activity_started("acp:s:1", "edit_file", a1);
    host.activity_running("acp:s:1");
    host.activity_finished(
        "acp:s:1",
        AcpActivityTerminalStatus::Completed,
        Some(json!({ "kind": "file_line_changes", "version": 1, "additions": 3, "deletions": 1 })),
    );
    let mut a2 = Map::new();
    a2.insert("path", json!("old.ts"));
    host.activity_started("acp:s:2", "delete_file", a2);
    host.activity_finished("acp:s:2", AcpActivityTerminalStatus::Failed, None);

    let snap = latest.lock().unwrap().clone().unwrap();
    let steps: Vec<&Value> = snap
        .get("steps")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|s| s.get("kind").and_then(Value::as_str) == Some("tool"))
        .collect();
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0].get("label").and_then(Value::as_str), Some("Edit file"));
    assert_eq!(steps[0].get("target").and_then(Value::as_str), Some("src/app.ts"));
    assert_eq!(steps[0].get("status").and_then(Value::as_str), Some("completed"));
    assert_eq!(steps[0].get("lineChanges"), Some(&json!({ "additions": 3, "deletions": 1 })));
    assert_eq!(steps[1].get("label").and_then(Value::as_str), Some("Delete file"));
    assert_eq!(steps[1].get("target").and_then(Value::as_str), Some("old.ts"));
    assert_eq!(steps[1].get("status").and_then(Value::as_str), Some("failed"));
}

/// ts: an approval waits on Aiden's card and maps the chosen scope to the agent's options
#[tokio::test]
async fn an_approval_waits_on_aidens_card_and_maps_the_chosen_scope_to_the_agents_options() {
    let (host, prompts, _, latest) =
        default_setup(GenerationToolApprovalOutcome::Allowed, Some(GenerationApprovalScope::Once));
    host.activity_started("acp:s:1", "run_command", Map::new());
    let answer = host
        .request_approval(
            AcpApprovalRequest {
                tool_call_id: "1".into(),
                activity_id: Some("acp:s:1".into()),
                kind: AcpApprovalKind::Command,
                file_change: None,
                title: "npm test".into(),
                paths: Vec::new(),
                warning: None,
                offers_always: true,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(answer, AcpApprovalOutcome::AllowOnce);
    {
        let ps = prompts.lock().unwrap();
        assert_eq!(ps[0].tool_name, "run_command");
        assert_eq!(ps[0].tool_call_id, "call-1");
        assert_eq!(ps[0].scopes, Some(vec![GenerationApprovalScope::Once, GenerationApprovalScope::Chat]));
        assert_eq!(ps[0].summary, "Google Antigravity wants to run a command: npm test");
    }
    let snap = latest.lock().unwrap().clone().unwrap();
    assert_eq!(
        snap.get("steps").and_then(Value::as_array).unwrap()[0].get("status").and_then(Value::as_str),
        Some("running")
    );

    let (chat_host, chat_prompts, _, _) =
        default_setup(GenerationToolApprovalOutcome::Allowed, Some(GenerationApprovalScope::Chat));
    let ans2 = chat_host
        .request_approval(
            AcpApprovalRequest {
                tool_call_id: "2".into(),
                activity_id: None,
                kind: AcpApprovalKind::FileChange,
                file_change: None,
                title: "Edit".into(),
                paths: vec!["a.ts".into()],
                warning: Some("Injected?".into()),
                offers_always: true,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ans2, AcpApprovalOutcome::AllowAlways);
    assert!(
        chat_prompts.lock().unwrap()[0].summary.contains("Files: a.ts\nWarning from Google Antigravity: Injected?")
    );

    let (denied_host, denied_prompts, _, _) = default_setup(GenerationToolApprovalOutcome::Denied, None);
    let ans3 = denied_host
        .request_approval(
            AcpApprovalRequest {
                tool_call_id: "3".into(),
                activity_id: None,
                kind: AcpApprovalKind::Command,
                file_change: None,
                title: "x".into(),
                paths: Vec::new(),
                warning: None,
                offers_always: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ans3, AcpApprovalOutcome::Reject);
    assert_eq!(denied_prompts.lock().unwrap()[0].scopes, None);

    let (detached_host, _, _, _) = default_setup(GenerationToolApprovalOutcome::Detached, None);
    let ans4 = detached_host
        .request_approval(
            AcpApprovalRequest {
                tool_call_id: "4".into(),
                activity_id: None,
                kind: AcpApprovalKind::Command,
                file_change: None,
                title: "x".into(),
                paths: Vec::new(),
                warning: None,
                offers_always: false,
            },
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(ans4, AcpApprovalOutcome::Cancelled);
}

/// ts: agent questions use the question prompt; custom or skipped answers are no answer
#[tokio::test]
async fn agent_questions_use_the_question_prompt_custom_or_skipped_answers_are_no_answer() {
    let q = AcpQuestion {
        title: "Which color?".into(),
        options: vec![
            AcpQuestionOption { id: "r".into(), label: "Red".into() },
            AcpQuestionOption { id: "b".into(), label: "Blue".into() },
        ],
    };
    let cases = vec![
        (
            AskUserQuestionResponse {
                prompt_id: "p".into(),
                cancelled: false,
                timed_out: false,
                answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: "Blue".into() }],
            },
            Some("b".to_owned()),
        ),
        (
            AskUserQuestionResponse {
                prompt_id: "p".into(),
                cancelled: false,
                timed_out: false,
                answers: vec![AskUserQuestionAnswer::Custom { question_index: 0, answer: "Green".into() }],
            },
            None,
        ),
        (
            AskUserQuestionResponse { prompt_id: "p".into(), cancelled: true, timed_out: false, answers: Vec::new() },
            None,
        ),
    ];
    for (resp, expected) in cases {
        let (host, _, _, _) = setup(
            GenerationToolApprovalOutcome::Allowed,
            None,
            None,
            Some(Arc::new(FixedQuestions(resp))),
            Some("/work/project".into()),
            Some(AcpRootIdentity { path: "/work/project".into(), device: "1".into(), inode: "2".into() }),
            Arc::new(|| AcpHostPermission::Ask),
            None,
        );
        assert_eq!(host.ask_question(q.clone(), CancellationToken::new()).await, expected);
    }
    assert!(
        question_for(&AcpQuestion {
            title: "Only one".into(),
            options: vec![AcpQuestionOption { id: "a".into(), label: "A".into() }],
        })
        .is_none()
    );
    assert_eq!(
        question_for(&AcpQuestion {
            title: "Many".into(),
            options: ["a", "b", "c", "d", "e"]
                .into_iter()
                .map(|id| AcpQuestionOption { id: id.into(), label: id.into() })
                .collect(),
        })
        .unwrap()
        .question
        .options
        .len(),
        4
    );
}

/// ts: mapped agent questions pass the renderer's question contract and answers map back
#[tokio::test]
async fn mapped_agent_questions_pass_the_renderers_question_contract_and_answers_map_back() {
    let awkward = AcpQuestion {
        title: "Pick one".into(),
        options: vec![
            AcpQuestionOption { id: "long".into(), label: "x".repeat(120) },
            AcpQuestionOption { id: "dup-1".into(), label: "Same".into() },
            AcpQuestionOption { id: "dup-2".into(), label: "Same".into() },
            AcpQuestionOption { id: "reserved".into(), label: "Other".into() },
        ],
    };
    let mapped = question_for(&awkward).unwrap();
    let prompt_json = json!({
        "version": 1,
        "promptId": "q-1",
        "streamId": "s-1",
        "toolCallId": "acp-question-1",
        "questions": [{
            "question": mapped.question.question,
            "header": mapped.question.header,
            "multiSelect": mapped.question.multi_select,
            "options": mapped.question.options.iter().map(|o| json!({
                "label": o.label,
                "description": o.description
            })).collect::<Vec<_>>()
        }]
    });
    let parsed = parse_ask_user_question_prompt(&prompt_json).expect("renderer accepts the prompt");
    let labels: Vec<String> = parsed.questions[0].options.iter().map(|o| o.label.clone()).collect();
    assert_eq!(labels.iter().collect::<HashSet<_>>().len(), 4);
    for label in &labels {
        assert!(label.chars().count() <= 60);
    }

    let (host, _, _, _) = setup(
        GenerationToolApprovalOutcome::Allowed,
        None,
        None,
        Some(Arc::new(FixedQuestions(AskUserQuestionResponse {
            prompt_id: "q-1".into(),
            cancelled: false,
            timed_out: false,
            answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: labels[2].clone() }],
        }))),
        Some("/work/project".into()),
        Some(AcpRootIdentity { path: "/work/project".into(), device: "1".into(), inode: "2".into() }),
        Arc::new(|| AcpHostPermission::Ask),
        None,
    );
    assert_eq!(host.ask_question(awkward, CancellationToken::new()).await.as_deref(), Some("dup-2"));
}

/// ts: tools the agent already has are not bridged; Aiden-only tools are
#[test]
fn tools_the_agent_already_has_are_not_bridged_aiden_only_tools_are() {
    let (host, _, _, _) = default_setup(GenerationToolApprovalOutcome::Allowed, None);
    let make = |name: &str| Tool {
        name: name.into(),
        description: name.into(),
        parameters: json!({ "type": "object", "properties": {} }),
        constrained_sampling: None,
    };
    let bridged: Vec<String> = host
        .bridgeable_tools(&[make("run_command"), make("edit_file"), make("browser_open"), make("todo"), make("grep")])
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(bridged, vec!["browser_open", "todo"]);
}

/// ts: folderless or no-access chats give the agent a scratch directory and no file roots
#[test]
fn folderless_or_no_access_chats_give_the_agent_a_scratch_directory_and_no_file_roots() {
    let (default_host, _, _, _) = default_setup(GenerationToolApprovalOutcome::Allowed, None);
    assert_eq!(
        default_host.roots(),
        vec![AcpRoot::Identity(AcpRootIdentity {
            path: "/work/project".into(),
            device: "1".into(),
            inode: "2".into()
        })]
    );

    let (no_id, _, _, _) = setup(
        GenerationToolApprovalOutcome::Allowed,
        None,
        None,
        None,
        Some("/work/project".into()),
        None,
        Arc::new(|| AcpHostPermission::Ask),
        None,
    );
    assert!(no_id.roots().is_empty());

    let (folderless, _, _, _) = setup(
        GenerationToolApprovalOutcome::Allowed,
        None,
        None,
        None,
        None,
        None,
        Arc::new(|| AcpHostPermission::Ask),
        None,
    );
    assert_eq!(folderless.cwd(), "/scratch");
    assert!(folderless.roots().is_empty());

    let (no_perm, _, _, _) = setup(
        GenerationToolApprovalOutcome::Allowed,
        None,
        None,
        None,
        Some("/work/project".into()),
        Some(AcpRootIdentity { path: "/work/project".into(), device: "1".into(), inode: "2".into() }),
        Arc::new(|| AcpHostPermission::None),
        None,
    );
    assert!(no_perm.roots().is_empty());
}

/// ts: a context rebuild notice is a visible, completed activity row
#[test]
fn a_context_rebuild_notice_is_a_visible_completed_activity_row() {
    let (host, _, _, latest) = default_setup(GenerationToolApprovalOutcome::Allowed, None);
    host.notice("rebuilt");
    let snap = latest.lock().unwrap().clone().unwrap();
    let step = &snap.get("steps").and_then(Value::as_array).unwrap()[0];
    assert_eq!(step.get("kind").and_then(Value::as_str), Some("tool"));
    assert_eq!(step.get("label").and_then(Value::as_str), Some("Started a fresh agent session from this chat"));
    assert_eq!(step.get("status").and_then(Value::as_str), Some("completed"));
}

/// ts: only attended desktop chats may host an agent harness
#[test]
fn only_attended_desktop_chats_may_host_an_agent_harness() {
    let attended = CanHostAcpHarnessInput {
        renderer_owner: true,
        remote_owner: false,
        bot: false,
        assistant: false,
        usage_source: None,
        interaction_surface: None,
    };
    assert!(can_host_acp_harness(&attended));
    assert!(can_host_acp_harness(&CanHostAcpHarnessInput {
        usage_source: Some("chat"),
        interaction_surface: Some("desktop"),
        ..attended.clone()
    }));
    let blocked = [
        CanHostAcpHarnessInput { renderer_owner: false, ..attended.clone() },
        CanHostAcpHarnessInput { remote_owner: true, ..attended.clone() },
        CanHostAcpHarnessInput { bot: true, ..attended.clone() },
        CanHostAcpHarnessInput { assistant: true, ..attended.clone() },
        CanHostAcpHarnessInput { usage_source: Some("scheduled"), ..attended.clone() },
        CanHostAcpHarnessInput { interaction_surface: Some("telegram"), ..attended },
    ];
    for input in &blocked {
        assert!(!can_host_acp_harness(input), "{input:?}");
    }
}

/// ts: confined agent file writes report ProducedFile provenance for live design pages and stop when access ends
#[test]
fn confined_agent_file_writes_report_produced_file_provenance_for_live_design_pages_and_stop_when_access_ends() {
    let seen = Arc::new(Mutex::new(Vec::<ProducedFileRecord>::new()));
    let seen_cb = Arc::clone(&seen);
    let perm = Arc::new(Mutex::new(AcpHostPermission::Ask));
    let perm_cb = Arc::clone(&perm);
    let (host, _, _, _) = setup(
        GenerationToolApprovalOutcome::Allowed,
        None,
        None,
        None,
        Some("/work/project".into()),
        Some(AcpRootIdentity { path: "/work/project".into(), device: "1".into(), inode: "2".into() }),
        Arc::new(move || *perm_cb.lock().unwrap()),
        Some(Arc::new(move |rec| seen_cb.lock().unwrap().push(rec))),
    );
    host.on_file_write("/work/project/design/home.html", None, "<h1>Home</h1>");
    host.on_file_write("/work/project/design/home.html", Some("<h1>Home</h1>"), "<h1>Updated</h1>");
    host.on_file_write("/outside/secret.html", None, "<h1>Out</h1>");
    *perm.lock().unwrap() = AcpHostPermission::None;
    host.on_file_write("/work/project/design/blocked.html", None, "<h1>No</h1>");

    let seen_list = seen.lock().unwrap().clone();
    assert_eq!(
        seen_list,
        vec![
            ProducedFileRecord { relative_path: "design/home.html".into(), operation: "written".into(), bytes: 13 },
            ProducedFileRecord { relative_path: "design/home.html".into(), operation: "edited".into(), bytes: 16 },
        ]
    );
    // TS reads these through design mode's `writtenPagePath` (`design-canvas/written-pages.ts`,
    // plan section 10 "v0.6 design and serve"; the ledger excludes the case to v0.6). Each record
    // must at least be a valid ProducedFile for the step's tool, which is what that helper reads.
    let pf0 = json!({
        "relativePath": seen_list[0].relative_path,
        "operation": seen_list[0].operation,
        "bytes": seen_list[0].bytes,
    });
    let pf1 = json!({
        "relativePath": seen_list[1].relative_path,
        "operation": seen_list[1].operation,
        "bytes": seen_list[1].bytes,
    });
    assert_eq!(
        parse_produced_file(Some(&pf0), "write_file")
            .and_then(|v| v.get("relativePath").and_then(Value::as_str).map(str::to_owned)),
        Some("design/home.html".to_owned())
    );
    assert_eq!(
        parse_produced_file(Some(&pf1), "edit_file")
            .and_then(|v| v.get("relativePath").and_then(Value::as_str).map(str::to_owned)),
        Some("design/home.html".to_owned())
    );
}

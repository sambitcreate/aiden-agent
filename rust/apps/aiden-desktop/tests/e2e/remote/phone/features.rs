//! rust-only: what a paired phone does on the desktop beside sending messages, over the desktop's
//! own wiring (`main/services/aiden-remote-service-main.ts:760-1130` and `:1818-1875`): chats
//! without a workspace, background jobs, the approval mode and rules, the Agent Slider's choice,
//! delegated agents and their questions, managed worktrees and a Bot chat's skills and progress.
//! The routes' own cases are ported in `crates/aiden-remote-server/tests/parity`.
//!
//! Loopback only (`AIDEN_REMOTE_LOOPBACK_ONLY=1`, curl `-k`); never the real Keychain.

use std::process::{Command, Stdio};

use aiden_bots::application_service::CreateBotChatInput;
use aiden_chat_orchestration::background_jobs::StartJobInput;
use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_e2e::{AppHarness, ScriptedCall, ToolScenario, read_json};
use aiden_fake_provider::{E2E_MODEL_ID, LM_STUDIO_PROVIDER_ID};
use aiden_feature_models::ModelsHost as _;
use aiden_json::{Object, Value, json};
use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};

use crate::remote_restart_and_media::{Phone, launch_and_pair, pair, text};

/// A request that the window takes part in, asked while the window keeps drawing.
fn while_drawing<T: Send + 'static>(
    app: &mut AppHarness,
    phone: &Phone,
    what: &str,
    request: impl FnOnce(Phone) -> T + Send + 'static,
) -> T {
    let phone = phone.clone();
    let asked = std::thread::spawn(move || request(phone));
    app.wait_until(what, |_| asked.is_finished());
    asked.join().expect("the request ends")
}

fn accept(phone: &Phone, key: &str, capabilities: &[&str]) {
    let (status, granted) = phone.post("/device/capabilities", key, &json!({ "accepts": capabilities }));
    assert_eq!(status, 200, "{capabilities:?}: {granted:?}");
}

fn object(value: &Value) -> Object {
    value.as_object().expect("an object").clone()
}

fn chat_field(app: &AppHarness, chat_id: &str, key: &str) -> Option<String> {
    let chat = app.state().services.chats.get(chat_id).expect("the store reads").expect("the chat exists");
    chat.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn open_chat(app: &mut AppHarness, chat_id: &str) {
    let id = chat_id.to_owned();
    app.h.update(move |s, tx| aiden_shell::host::SidebarHost::open_chat(s, &id, tx));
    app.pump();
}

fn listed_workspace(phone: &Phone, id: &str) -> Option<Value> {
    phone.listed("/workspaces", "workspaces").into_iter().find(|workspace| text(workspace, "id") == id)
}

/// Revision 51: each chat without a workspace gets a private folder of its own, which the window
/// lists under Chats and which goes away once its empty chat moves to a workspace.
#[test]
fn a_phones_chats_without_a_workspace_each_get_a_folder_that_leaves_with_its_empty_chat() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let project = phone.workspace();

    // The folder the phone named is gone by now, so this chat gets a fresh one.
    let gone = json!({ "workspaceId": "workspace-gone-0001", "noWorkspace": true });
    let (status, first) = phone.post("/chats", "no-workspace-key-0001", &gone);
    assert_eq!(status, 201, "{first:?}");
    let folder = text(&first, "workspaceId").to_owned();
    assert!(!folder.is_empty() && folder != project && folder != "workspace-gone-0001", "{first:?}");
    let listed = listed_workspace(&phone, &folder).expect("the phone lists the folder it chats in");
    assert_eq!(listed.get("noWorkspace"), Some(&Value::Bool(true)), "{listed:?}");
    app.wait_until("the window knows the folder", |app| {
        app.state().workspaces.iter().any(|workspace| workspace.id == folder)
    });

    // That folder holds a chat, so the next one does not share it.
    let taken = json!({ "workspaceId": folder.as_str(), "noWorkspace": true });
    let (status, second) = phone.post("/chats", "no-workspace-key-0002", &taken);
    assert_eq!(status, 201, "{second:?}");
    let other = text(&second, "workspaceId").to_owned();
    assert!(other != folder && other != project, "each chat keeps its own folder: {second:?}");

    // An empty chat moves to the project, and its folder is let go of.
    let (status, body) = phone.send(
        "POST",
        &format!("/chats/{}/move", text(&second, "id")),
        &[("idempotency-key", "no-workspace-key-0003"), ("if-match", text(&second, "revision"))],
        Some(&json!({ "workspaceId": project.as_str(), "confirmedForeground": true })),
    );
    let moved = aiden_json::parse_bytes(&body).unwrap_or(Value::Null);
    assert_eq!((status, text(&moved, "workspaceId")), (200, project.as_str()), "{moved:?}");
    assert!(listed_workspace(&phone, &other).is_none(), "nothing chats in that folder any more");
    assert!(listed_workspace(&phone, &folder).is_some(), "the other chat keeps its folder");
    app.wait_until("the window forgets the folder", |app| {
        app.state().workspaces.iter().all(|workspace| workspace.id != other)
    });

    // A phone from before the Chats group keeps the workspace it named.
    let (status, plain) = phone.post("/chats", "no-workspace-key-0004", &json!({ "workspaceId": project.as_str() }));
    assert_eq!((status, text(&plain, "workspaceId")), (201, project.as_str()), "{plain:?}");
}

/// Revision 48: a phone lists the jobs this chat started here and stops one, only in its own chat.
#[test]
fn a_phone_lists_a_chats_background_jobs_and_stops_one() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let (chat_id, other) = (phone.create_chat("chat-create-key-0000011"), phone.create_chat("chat-create-key-0000012"));
    let cwd = app.workspace_dir().to_path_buf();
    let job = app
        .state()
        .services
        .background_jobs
        .start(StartJobInput {
            chat_id: &chat_id,
            workspace_id: &phone.workspace(),
            cwd: &cwd,
            command: "sleep 60",
            description: Some("Run the dev server"),
            env: Vec::new(),
            stop_when_chat_settles: false,
        })
        .expect("the job starts");
    let jobs = format!("/chats/{chat_id}/jobs");
    let (status, _) = phone.get(&jobs);
    assert_eq!(status, 403, "a phone asks for the jobs it can show");
    accept(&phone, "accept-key-jobs-0001", &["chat:jobs"]);

    let listed = phone.listed(&jobs, "jobs");
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!((text(&listed[0], "id"), text(&listed[0], "state")), (job.id.as_str(), "running"));
    assert_eq!(text(&listed[0], "label"), "Run the dev server");
    assert!(phone.listed(&format!("/chats/{other}/jobs"), "jobs").is_empty(), "another chat has none");

    let stop = |chat: &str, key: &str| {
        phone.post(&format!("/chats/{chat}/jobs/{}/stop", job.id), key, &Value::Object(Object::new()))
    };
    assert_eq!(stop(&other, "stop-job-key-000001").0, 404, "a job is stopped from its own chat");
    let (status, after) = stop(&chat_id, "stop-job-key-000002");
    assert_eq!(status, 200, "{after:?}");
    let after = after.get("jobs").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!((text(&after[0], "state"), text(&after[0], "endReason")), ("stopped", "person"), "{after:?}");
    app.wait_until("the job ended here too", |app| {
        let jobs = app.state().services.background_jobs.list(&chat_id);
        jobs.iter().all(|job| job.ended_at.is_some())
    });
}

/// Revision 61: the approval mode and the rules a phone changes are this window's own.
#[test]
fn a_phone_changes_the_approval_mode_and_rules_that_this_window_uses() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    app.resize((1280.0, 1800.0));
    assert_eq!(phone.get("/approvals/mode").0, 403, "a phone asks for the page it can show");
    accept(&phone, "accept-key-rules-001", &["approvals:settings"]);

    let (status, mode) = phone.get("/approvals/mode");
    assert_eq!((status, mode.get("autoAvailable")), (200, Some(&Value::Bool(true))), "a model is connected: {mode:?}");
    let saved = |app: &AppHarness| {
        let config = read_json(&app.paths().user_data.join("settings.json"));
        config.get("settings").map(|settings| text(settings, "approvalMode").to_owned()).unwrap_or_default()
    };
    for wanted in ["never", "ask"] {
        let body = json!({ "mode": wanted });
        let changed = while_drawing(&mut app, &phone, "the mode is saved", move |phone| {
            phone.send("PUT", "/approvals/mode", &[], Some(&body))
        });
        let view = aiden_json::parse_bytes(&changed.1).unwrap_or(Value::Null);
        assert_eq!((changed.0, text(&view, "mode")), (200, wanted), "{view:?}");
        assert_eq!(saved(&app), wanted, "the window's own setting");
    }

    let rule = json!({ "target": { "kind": "site", "host": "github.com" }, "decision": "allow" });
    let (status, rules) = while_drawing(&mut app, &phone, "the rule is added", move |phone| {
        phone.post("/approvals/rules", "add-rule-key-0000001", &rule)
    });
    assert_eq!(status, 200, "{rules:?}");
    let row_of = |rules: &Value| {
        let rows = rules.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
        rows.into_iter().find(|row| text(row, "title").contains("github.com"))
    };
    let row = row_of(&rules).expect("the new rule is listed");
    assert_eq!(text(&row, "group"), "allow", "{row:?}");
    let on_disk = |app: &AppHarness| {
        let rules = read_json(&app.paths().user_data.join("approval-rules.json"));
        rules.get("rules").and_then(Value::as_array).cloned().unwrap_or_default()
    };
    assert_eq!(on_disk(&app).len(), 1);

    let options = while_drawing(&mut app, &phone, "the picker", |phone| phone.get("/approvals/rules/picker"));
    let options = options.1.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(options.iter().any(|option| text(option, "label") == "Run commands"), "{options:?}");

    // The window's page shows the phone's rule, and the phone's next change to it.
    crate::open_settings_section(&mut app, aiden_settings_core::SettingsSection::Approvals);
    app.wait_until("the phone's rule", |app| app.role("radiogroup", "Decision for github.com").is_some());
    let change = json!({ "ref": row.get("ref").cloned().unwrap_or(Value::Null), "decision": "block" });
    let (status, rules) = while_drawing(&mut app, &phone, "the rule is changed", move |phone| {
        phone.post("/approvals/rules/change", "change-rule-key-0001", &change)
    });
    assert_eq!(status, 200, "{rules:?}");
    let row = row_of(&rules).expect("the rule is still listed");
    assert_eq!(text(&row, "group"), "block", "{row:?}");
    assert_eq!(on_disk(&app).iter().map(|rule| text(rule, "decision")).collect::<Vec<_>>(), ["block"]);

    let remove = json!({ "ref": row.get("ref").cloned().unwrap_or(Value::Null) });
    for (wanted, key) in [(200, "remove-rule-key-0001"), (404, "remove-rule-key-0002")] {
        let remove = remove.clone();
        let (status, rules) = while_drawing(&mut app, &phone, "the rule is removed", move |phone| {
            phone.post("/approvals/rules/remove", key, &remove)
        });
        assert_eq!(status, wanted, "{rules:?}");
    }
    app.wait_until("the rule leaves the window", |app| app.role("radiogroup", "Decision for github.com").is_none());
    assert!(on_disk(&app).is_empty());
}

/// Revision 70: the stop a phone's Agent Slider ran on becomes the chat's own, and only then.
#[test]
fn a_phones_agent_slider_choice_becomes_the_chats_own() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let chat_id = phone.create_chat("chat-create-key-0000021");
    let turn = |app: &mut AppHarness, key: &str, prompt: &str| {
        let body = json!({
            "text": prompt, "providerId": LM_STUDIO_PROVIDER_ID, "modelId": E2E_MODEL_ID, "saveSelection": true,
        });
        let (status, sent) = phone.post(&format!("/chats/{chat_id}/turns"), key, &body);
        assert_eq!(status, 202, "{sent:?}");
        let stream = format!("/streams/{}", text(&sent, "streamId"));
        app.wait_until("the phone's reply ends", |_| text(&phone.get(&stream).1, "state") == "done");
    };

    turn(&mut app, "turn-slider-key-00000", "A chat has a model of its own from its first message");
    open_chat(&mut app, &chat_id);
    app.wait_until("the reply here", |app| !app.state().turns.live.contains_key(&chat_id));
    app.h.update(|s, _| s.choose_stop(LM_STUDIO_PROVIDER_ID, E2E_MODEL_ID, Some("high")));
    assert_eq!(chat_field(&app, &chat_id, "thinkingLevel").as_deref(), Some("high"));

    turn(&mut app, "turn-slider-key-00001", "Before the slider");
    assert_eq!(chat_field(&app, &chat_id, "thinkingLevel").as_deref(), Some("high"), "it only ran this turn");
    accept(&phone, "accept-key-slider-01", &["chat:agent-slider"]);
    let stop = |id: &str, model: Option<&str>| AgentSliderStop {
        id: id.to_owned(),
        label: id.to_owned(),
        provider_id: model.map(|_| LM_STUDIO_PROVIDER_ID.to_owned()),
        model: model.map(str::to_owned),
        thinking_level: None,
    };
    let slider = AgentSliderSettings {
        stops: vec![stop("Fast", Some(E2E_MODEL_ID)), stop("Deep", None), stop("Spare", None)],
        home_stop_id: "Fast".to_owned(),
    };
    app.h.update(|s, _| s.save_agent_slider(slider).expect("the slider saves"));
    let (status, models) = phone.get("/models");
    let stops = models.get("agentSlider").and_then(|slider| slider.get("stops")).and_then(Value::as_array);
    assert!(status == 200 && stops.is_some_and(|stops| stops.len() == 3), "{models:?}");
    turn(&mut app, "turn-slider-key-00002", "On the slider's stop");
    assert_eq!(chat_field(&app, &chat_id, "model").as_deref(), Some(E2E_MODEL_ID));
    assert_eq!(chat_field(&app, &chat_id, "thinkingLevel"), None, "that stop has no level, so the chat has none");
}

/// Revisions 71 to 76: a phone sees this window's helpers, stops a running one and answers the
/// question another one waits on.
#[test]
fn a_phone_follows_a_windows_helpers_answers_ones_question_and_stops_another() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    accept(&phone, "accept-key-agents-01", &["agents:background-v1", "agents:control-v1", "agents:questions-v1"]);
    let marker = "E2E phone helper: check the logs";
    let child = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: marker.to_owned(),
            calls: vec![ScriptedCall {
                name: "contact_supervisor".to_owned(),
                arguments: object(&json!({
                    "kind": "need_decision", "summary": "Should I remove the stale log files?",
                    "options": ["Keep them", "Remove them"],
                })),
            }],
            final_text: "Kept the stale log files as decided.".to_owned(),
        })
        .expect("enqueue the helper");
    let delegate = |app: &mut AppHarness, prompt: &str, label: &str, task: &str| {
        app.provider
            .enqueue_tool_scenario(ToolScenario {
                prompt: prompt.to_owned(),
                calls: vec![ScriptedCall {
                    name: "subagent".to_owned(),
                    arguments: object(&json!({
                        "execution": "background", "tasks": [{ "role": "scout", "label": label, "task": task }],
                    })),
                }],
                final_text: format!("{label} is under way."),
            })
            .expect("enqueue the parent");
        app.send_with_button(prompt);
        app.wait_until("the parent's reply", |app| app.has_text_containing(&format!("{label} is under way.")));
    };
    delegate(&mut app, "Start a scout that checks the logs.", "Check the logs", marker);
    let chat_id = app.state().open_chat_id().expect("an open chat").to_owned();
    let agents = format!("/chats/{chat_id}/agents");
    let roster = |phone: &Phone| {
        let (status, roster) = phone.get(&agents);
        assert_eq!(status, 200, "{roster:?}");
        roster.get("agents").and_then(Value::as_array).cloned().unwrap_or_default()
    };
    let question = |phone: &Phone| {
        let asking = roster(phone).into_iter().find(|agent| agent.get("pendingQuestion").is_some())?;
        Some((text(&asking, "agentId").to_owned(), asking.get("pendingQuestion").cloned()?))
    };
    app.wait_until("the helper's question on the phone", |_| question(&phone).is_some());
    let (agent_id, asked) = question(&phone).expect("the question");
    assert_eq!(text(&asked, "summary"), "Should I remove the stale log files?");
    assert_eq!(asked.get("options"), Some(&json!(["Keep them", "Remove them"])));

    let answer = format!("{agents}/{agent_id}/questions/{}/answer", text(&asked, "questionId"));
    let (status, answered) = phone.post(&answer, "answer-agent-key-001", &json!({ "reply": "Keep them" }));
    assert_eq!(status, 200, "{answered:?}");
    assert!(!aiden_json::to_string(&answered).contains("pendingQuestion"), "{answered:?}");
    app.wait_until("the helper goes on", |_| child.state().completed);
    assert!(child.state().error.is_none(), "{:?}", child.state().error);
    let (_, reply) = child.state().results.first().cloned().expect("the helper's tool result");
    assert!(aiden_json::to_string(&reply).contains("Keep them"), "{reply:?}");
    let (status, _) = phone.post(&answer, "answer-agent-key-002", &json!({ "reply": "Remove them" }));
    assert!((400..500).contains(&status), "a question is answered once: {status}");
    app.wait_until("the helper finished", |_| {
        roster(&phone).iter().any(|agent| text(agent, "agentId") == agent_id && text(agent, "state") == "completed")
    });

    // The next helper's reply never comes, so only a stop ends it.
    let endless = app.provider.enqueue_streamed_reply("E2E phone helper: read everything").expect("a held reply");
    delegate(&mut app, "Start a scout that reads everything.", "Read everything", "E2E phone helper: read everything");
    let running = |phone: &Phone| {
        let mut agents = roster(phone).into_iter();
        agents.find(|agent| text(agent, "label") == "Read everything" && text(agent, "state") == "running")
    };
    app.wait_until("the second helper runs", |_| running(&phone).is_some());
    let second = text(&running(&phone).expect("the second helper"), "agentId").to_owned();
    let (status, stopped) =
        phone.post(&format!("{agents}/{second}/interrupt"), "stop-agent-key-00001", &Value::Object(Object::new()));
    assert_eq!(status, 200, "{stopped:?}");
    app.wait_until("the second helper stopped", |app| {
        use aiden_transcript_core::subagent_view::SubagentViewState::{Interrupted, Stopped};
        let helpers = app.state().open_chat_subagent_views();
        helpers.iter().any(|helper| helper.label == "Read everything" && matches!(helper.state, Interrupted | Stopped))
    });
    endless.finish(false);
}

/// A reply that asks again at once: each question reaches the phone, whoever answered the last
/// one (`settledByHost`: the window, then a paired Mac), and the reply goes on to its end.
#[test]
fn each_question_in_a_row_reaches_the_phone_whoever_answered_the_one_before() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let mac = pair(&mut app, "mac", false);
    let chat_id = phone.create_chat("chat-create-key-0000031");
    open_chat(&mut app, &chat_id);
    let ask = |question: &str| ScriptedCall {
        name: "ask_user_question".to_owned(),
        arguments: object(&json!({ "questions": [{
            "question": question, "header": "Format",
            "options": [{ "label": "JSON", "description": "Data." }, { "label": "YAML", "description": "Text." }],
        }] })),
    };
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: "Ask me three things".to_owned(),
            calls: vec![ask("Which format first?"), ask("Which format second?"), ask("Which format third?")],
            final_text: "Three answers it is.".to_owned(),
        })
        .expect("enqueue the questions");
    let sent = json!({ "text": "Ask me three things" });
    let (status, sent) = phone.post(&format!("/chats/{chat_id}/turns"), "turn-start-key-0000031", &sent);
    assert_eq!(status, 202, "{sent:?}");
    let stream = text(&sent, "streamId").to_owned();
    let pending = |phone: &Phone, asked: &str| {
        let (_, view) = phone.get(&format!("/streams/{stream}/question"));
        let question = view.get("question").filter(|question| !question.is_null())?.clone();
        aiden_json::to_string(&question).contains(asked).then(|| text(&question, "promptId").to_owned())
    };
    let answer = json!({ "cancelled": false, "answers": [{ "questionIndex": 0, "kind": "option", "answer": "JSON" }] });

    app.wait_until("the first question on the phone", |_| pending(&phone, "Which format first?").is_some());
    app.wait_until("the first question here", |app| app.role("heading", "Which format first?").is_some());
    app.click_key(&aiden_feature_composer::option_key(0, 0));
    app.pump();
    app.click_button("Submit");
    app.wait_until("the second question on the phone", |_| pending(&phone, "Which format second?").is_some());

    let second = pending(&phone, "Which format second?").expect("the second question");
    let (status, answered) =
        mac.post(&format!("/runs/{stream}/questions/{second}/respond"), "run-question-key-0031", &answer);
    assert_eq!(status, 200, "{answered:?}");
    app.wait_until("the third question on the phone", |_| pending(&phone, "Which format third?").is_some());

    let third = pending(&phone, "Which format third?").expect("the third question");
    let (status, answered) = phone.post(&format!("/questions/{third}/respond"), "question-key-0000031", &answer);
    assert_eq!(status, 200, "{answered:?}");
    app.wait_until("the reply ends", |_| text(&phone.get(&format!("/streams/{stream}")).1, "state") == "done");
    assert!(scenario.state().completed && scenario.state().error.is_none(), "{:?}", scenario.state().error);

    // What the phone reads again later names every question.
    let (_, events) = phone.send("GET", &format!("/streams/{stream}/events"), &[("accept", "text/event-stream")], None);
    let events = String::from_utf8_lossy(&events).into_owned();
    for asked in ["Which format first?", "Which format second?", "Which format third?"] {
        assert!(events.contains(asked), "{asked}: {events}");
    }
}

fn git(cwd: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-c", "user.name=Aiden E2E", "-c", "user.email=e2e@example.invalid", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn_locked()
        .and_then(std::process::Child::wait_with_output)
        .expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

/// `worktrees: workspaceWorktreeApplicationService`: a phone makes a managed worktree beside the
/// project and removes it again, never over a change it has not seen.
#[test]
fn a_phone_makes_a_managed_worktree_and_removes_the_one_it_has_seen() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let repository = app.workspace_dir().to_path_buf();
    git(&repository, &["init", "-q", "-b", "main"]);
    git(&repository, &["add", "-A"]);
    git(&repository, &["commit", "-q", "--allow-empty", "-m", "Initial commit"]);
    let project = phone.workspace();
    let make = format!("/workspaces/{project}/git/worktrees");
    let body = json!({ "branch": "feature/phone", "name": "Phone fix", "confirmedForeground": true });
    let (status, made) = while_drawing(&mut app, &phone, "the worktree is made", move |phone| {
        phone.post(&make, "worktree-make-key-001", &body)
    });
    assert_eq!((status, text(&made, "status")), (202, "succeeded"), "{made:?}");
    let worktree = made.get("result").map(|result| text(result, "workspaceId").to_owned()).unwrap_or_default();
    let listed = listed_workspace(&phone, &worktree).expect("the worktree is a workspace on the phone");
    assert_eq!(text(&listed, "name"), "Phone fix", "{listed:?}");
    let shown = |app: &AppHarness| app.state().workspaces.iter().any(|workspace| workspace.id == worktree);
    app.wait_until("the worktree in the window", shown);
    let folder = {
        let config = read_json(&app.paths().user_data.join("config.json"));
        let saved = config.get("workspaces").and_then(Value::as_array).cloned().unwrap_or_default();
        let saved = saved.iter().find(|workspace| text(workspace, "id") == worktree).expect("the saved worktree");
        std::path::PathBuf::from(text(saved, "folderPath"))
    };
    assert!(folder.join(".git").exists(), "{}", folder.display());

    let remove = |app: &mut AppHarness, revision: String, key: &'static str| {
        let path = format!("/workspaces/{worktree}/git/managed-worktree");
        let (status, body) = while_drawing(app, &phone, "the removal is answered", move |phone| {
            let headers = [("idempotency-key", key), ("if-match", revision.as_str())];
            phone.send("DELETE", &path, &headers, Some(&json!({ "confirmedForeground": true })))
        });
        (status, String::from_utf8_lossy(&body).into_owned())
    };
    let (status, refused) = remove(&mut app, format!("rev_{}", "r".repeat(43)), "worktree-drop-key-001");
    assert_eq!(status, 409, "{refused}");
    assert!(refused.contains("revision_conflict") && refused.contains("currentRevision"), "{refused}");
    assert!(folder.exists() && shown(&app), "nothing was removed");

    let (status, removed) = remove(&mut app, text(&listed, "revision").to_owned(), "worktree-drop-key-002");
    assert_eq!(status, 202, "{removed}");
    assert!(!folder.exists(), "the folder is gone");
    app.wait_until("the worktree leaves the window", |app| !shown(app));
    assert!(listed_workspace(&phone, &worktree).is_none());
}

/// A Bot's chat on a phone: the skills are the ones this Bot may use, and its progress is read by
/// a phone that may see Bots only.
#[test]
fn a_phone_reads_a_bot_chats_skills_and_progress_only_where_it_may_see_bots() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (mut app, phone) = launch_and_pair();
    let other = pair(&mut app, "iphone", false);
    crate::chat_message_queue::save_skill(&mut app, "Release notes", "Write release notes, newest first.");
    let bot = json!({
        "name": "Planner", "purpose": "Plan the week", "instructions": "Help me plan.",
        "avatar": { "version": 1, "shape": "orb", "color": "sky" },
    });
    let (status, bot) = phone.post("/bots", "create-bot-key-0000041", &bot);
    assert_eq!(status, 201, "{bot:?}");
    let bot_id = text(&bot, "id").to_owned();
    app.state().services.bots.acknowledge_notice("continue_full", false).expect("the notice is acknowledged");
    let chat = app
        .state()
        .services
        .bots
        .runtime
        .app_service
        .create_chat(&CreateBotChatInput {
            audience_id: phone.device_id.clone(),
            bot_id,
            provider_id: Some(LM_STUDIO_PROVIDER_ID.to_owned()),
            model: Some(E2E_MODEL_ID.to_owned()),
            chat_id: None,
            assert_current: None,
        })
        .expect("the Bot's chat");

    let (status, skills) = phone.get(&format!("/chats/{}/skills", chat.id));
    assert_eq!(status, 200, "{skills:?}");
    let skills = skills.get("skills").and_then(Value::as_array).cloned().unwrap_or_default();
    assert!(skills.iter().any(|skill| text(skill, "name") == "Release notes"), "{skills:?}");
    assert!(skills.iter().all(|skill| skill.get("available") == Some(&Value::Bool(true))), "{skills:?}");
    assert_eq!(other.get(&format!("/chats/{}/skills", chat.id)).0, 404, "this phone sees no Bots");

    let (status, tasks) = phone.get(&format!("/chats/{}/tasks", chat.id));
    assert_eq!((status, text(&tasks, "chatId")), (200, chat.id.as_str()), "{tasks:?}");
    assert_eq!(phone.get(&format!("/chats/{}/agents", chat.id)).0, 200);
    assert_eq!(other.get(&format!("/chats/{}/tasks", chat.id)).0, 404, "this phone sees no Bots");
}

/// `aiden-remote-service-main.ts` (`chatSkills`): a phone lists a chat's skills without the ones of tools that only
/// this computer's window has.
#[test]
fn a_phone_lists_a_chats_skills_without_the_windows_own() {
    let _remote_ports = aiden_e2e::hold_remote_port_range();
    let (_app, phone) = launch_and_pair();
    let workspace = phone.workspace();
    let (status, chat) = phone.post("/chats", "create-chat-key-000051", &json!({ "workspaceId": workspace }));
    assert_eq!(status, 201, "{chat:?}");
    let (status, skills) = phone.get(&format!("/chats/{}/skills", text(&chat, "id")));
    assert_eq!(status, 200, "{skills:?}");
    let listed = skills.get("skills").and_then(Value::as_array).cloned().unwrap_or_default();
    let names: Vec<&str> = listed.iter().map(|skill| text(skill, "name")).collect();
    assert!(names.contains(&"aiden-app"), "{names:?}");
    for name in ["aiden-artifacts", "aiden-hooks", "aiden-design"] {
        assert!(!names.contains(&name), "{name} is listed: {names:?}");
    }
}

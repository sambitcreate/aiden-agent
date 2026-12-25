//! Rust-only: a custom agent's narrowed write tools reach the desktop child (TS
//! `customAgentAllowedWriteTools` -> `assembleSubagentTools({ allowedWriteTools })`,
//! `subagent-supervisor-core.ts` / `subagent-background-bridge.ts`). No TS test drives this through
//! the app; these run an approved project agent that declares `tools: [read_file, edit_file]`
//! through the real desktop supervisor (foreground) and background launch, and read the tool list
//! the child model was offered from the loopback fake provider.

use aiden_e2e::{AppHarness, Options, ScriptedCall, ToolScenario};
use aiden_json::{Object, Value};

fn object(val: Value) -> Object {
    val.as_object().expect("json object").clone()
}

const EDIT_ONLY_AGENT: &str = "---\nname: edit-only\ndescription: Applies small edits to existing files.\nbaseRole: implementer\ntools: [read_file, edit_file]\n---\n\nEdit existing files only; never create new ones.\n";

/// Writes `.aiden/agents/edit-only.md` in the workspace and approves its exact digest, as the
/// Settings Agents page does (`service.approve({ source: "project", ... })`).
fn approve_edit_only_agent(app: &AppHarness) {
    use aiden_subagents::agent_discovery::{
        DiscoverWorkspace, SubagentAgentsService, approve_custom_subagent_on_disk, discover_subagent_agents,
    };
    use aiden_subagents::agent_trust_store::CustomAgentSource;
    let workspace_dir = app.workspace_dir().to_path_buf();
    let profile = app.paths().user_data.clone();
    let home = app.paths().home.clone();
    let path = workspace_dir.join(".aiden").join("agents").join("edit-only.md");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, EDIT_ONLY_AGENT).unwrap();
    let (p, h) = (profile.clone(), home.clone());
    let service = SubagentAgentsService::new(move || p.clone(), move || h.clone());
    service.load();
    let inventory = discover_subagent_agents(
        &home,
        &[DiscoverWorkspace { workspace_id: None, workspace_name: None, workspace_root: workspace_dir.clone() }],
        &service.trust_store,
    );
    let entry =
        inventory.project.iter().find(|e| e.relative_path.ends_with("edit-only.md")).cloned().expect("agent listed");
    let digest = entry.definition.as_ref().expect("valid definition").digest.clone();
    approve_custom_subagent_on_disk(
        CustomAgentSource::Project,
        &home,
        Some(&workspace_dir),
        &entry.relative_path,
        &digest,
        &service.trust_store,
    )
    .expect("approve");
}

/// The tool names of the first model request whose conversation carries `marker`.
fn offered_tools(app: &AppHarness, marker: &str) -> Option<Vec<String>> {
    app.provider.requests().into_iter().find_map(|request| {
        let body = request.body.as_object()?;
        let messages = body.get("messages")?.as_array()?;
        let user_text = messages
            .iter()
            .filter(|m| m.as_object().and_then(|o| o.get("role")).and_then(Value::as_str) == Some("user"))
            .map(aiden_json::to_string)
            .collect::<String>();
        if !user_text.contains(marker) {
            return None;
        }
        let tools = body.get("tools")?.as_array()?;
        Some(
            tools
                .iter()
                .filter_map(|tool| {
                    let function = tool.as_object()?.get("function")?.as_object()?;
                    function.get("name")?.as_str().map(str::to_owned)
                })
                .collect(),
        )
    })
}

fn run_edit_only_agent(execution: &str, marker: &str) -> Vec<String> {
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("full"));
    app.finish_lm_studio_onboarding();
    approve_edit_only_agent(&app);

    let child = app.provider.enqueue_streamed_reply(marker).expect("enqueue child");
    let prompt = format!("Custom agent tools ({execution}): ask the edit-only agent to tidy the notes.");
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.clone(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": execution,
                    "tasks": [{
                        "role": "implementer",
                        "label": "Tidy the notes",
                        "task": marker,
                        "agent": "edit-only"
                    }]
                })),
            }],
            final_text: "The helper agent is on it.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(&prompt);
    if !app.try_wait_until(20_000, &|a| offered_tools(a, marker).is_some()) {
        let last = app.provider.requests().last().map(|r| aiden_json::to_string(&r.body)).unwrap_or_default();
        panic!("child model request never sent; last request: {last}");
    }
    child.push("Tidied.");
    child.finish(false);
    app.wait_until("parent turn settles", |a| a.has_text_containing("The helper agent is on it."));
    assert!(scenario.state().error.is_none(), "{:?}", scenario.state().error);
    offered_tools(&app, marker).expect("child request")
}

/// A foreground custom agent declaring `tools: [read_file, edit_file]` gets `edit_file` but never
/// `write_file`, even though its implementer authority grants workspace writes.
#[test]
fn foreground_custom_agent_child_is_offered_only_its_declared_write_tools() {
    let tools = run_edit_only_agent("foreground", "E2E edit-only foreground child");
    assert!(tools.iter().any(|t| t == "edit_file"), "edit_file offered: {tools:?}");
    assert!(!tools.iter().any(|t| t == "write_file"), "write_file must be withheld: {tools:?}");
    assert!(tools.iter().any(|t| t == "read_file"), "read_file offered: {tools:?}");
    assert!(!tools.iter().any(|t| t == "grep" || t == "glob" || t == "list_dir"), "undeclared read tools: {tools:?}");
}

/// The same agent launched in the background keeps the narrowed write tools.
#[test]
fn background_custom_agent_child_is_offered_only_its_declared_write_tools() {
    let tools = run_edit_only_agent("background", "E2E edit-only background child");
    assert!(tools.iter().any(|t| t == "edit_file"), "edit_file offered: {tools:?}");
    assert!(!tools.iter().any(|t| t == "write_file"), "write_file must be withheld: {tools:?}");
}

/// TS `prepareHybridBackgroundRunGrants` + background runtime acceptance: a background
/// implementer in a Full workspace gets upfront write/shell run grants with no prompt, and its
/// `verified` acceptance gate runs the host verify command under the pre-granted shell grant
/// before the run completes `accepted` (with the `verifying` milestone and a durable record).
fn run_gated_background_implementer(permission: &str, upfront_cards: &[&str], gated: bool) {
    let mut app = AppHarness::launch(
        Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission(permission),
    );
    app.finish_lm_studio_onboarding();
    let marker = "E2E gated background implementer child";
    let child = app.provider.enqueue_streamed_reply(marker).expect("enqueue child");
    let prompt = "Gated background: ask an implementer to tidy the notes and verify.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "background",
                    "tasks": [{
                        "role": "implementer",
                        "label": "Tidy and verify",
                        "task": marker,
                        "acceptance": if gated {
                            aiden_json::json!({ "mode": "verified", "verify": { "command": "echo ok", "timeoutMs": 5000 }, "reviewRequired": false })
                        } else {
                            aiden_json::json!("none")
                        }
                    }]
                })),
            }],
            final_text: "The gated helper is running.".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    // Ask: one upfront card per lane (write, then shell) before the run detaches. The card names
    // the grant and its button (chat-approval-card.tsx:630 and :796).
    for card in upfront_cards {
        app.wait_until("upfront run-grant card", |a| {
            a.has_text_containing(card) && a.button("Allow for run").is_some()
        });
        assert!(offered_tools(&app, marker).is_none(), "the child waits for the upfront grant");
        app.click_button("Allow for run");
    }
    app.wait_until("child model request sent", |a| offered_tools(a, marker).is_some());
    let tools = offered_tools(&app, marker).expect("child request");
    assert!(tools.iter().any(|t| t == "write_file") && tools.iter().any(|t| t == "run_command"), "{tools:?}");
    child.push("Tidied the notes.");
    child.finish(false);

    let store = app.state().services.subagent_tools.run_store_v2.clone().expect("V2 run store");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let settled = |rt: &tokio::runtime::Runtime| {
        rt.block_on(store.background_list())
            .ok()
            .and_then(|runs| runs.into_iter().find(|r| r.snapshot.label == "Tidy and verify"))
            .filter(|r| r.snapshot.state.is_terminal())
    };
    app.wait_until("background run settles", |_| settled(&rt).is_some());
    let run = settled(&rt).expect("background run settles");
    assert!(scenario.state().error.is_none(), "{:?}", scenario.state().error);
    if !gated {
        assert_eq!(run.snapshot.state, aiden_subagents::wire::SubagentRunStateV2::Completed, "{:?}", run.snapshot);
        assert_eq!(run.snapshot.acceptance_status, None);
        return;
    }
    let debug_record = rt.block_on(store.get_acceptance_record(&run.snapshot.run_id));
    assert_eq!(
        run.snapshot.state,
        aiden_subagents::wire::SubagentRunStateV2::Completed,
        "report: {:?}\nrecord: {debug_record:?}",
        run.terminal_report
    );
    assert_eq!(run.snapshot.acceptance_status, Some(aiden_subagents::wire::SubagentAcceptanceStatus::Accepted));
    assert_eq!(run.acceptance_status, Some(aiden_subagents::wire::SubagentAcceptanceStatus::Accepted));
    assert!(
        run.snapshot
            .milestones
            .as_ref()
            .is_some_and(|m| m.contains(&aiden_subagents::wire::SubagentMilestoneKind::Verifying)),
        "{:?}",
        run.snapshot.milestones
    );
    let record = rt
        .block_on(store.get_acceptance_record(&run.snapshot.run_id))
        .expect("acceptance record read")
        .expect("acceptance record saved");
    assert_eq!(record.status, aiden_subagents::wire::SubagentAcceptanceStatus::Accepted);
    assert_eq!(record.verify_exit_code, Some(0));
    // The verify command ran under the upfront shell grant: no verify card was ever shown.
    assert!(app.button("Allow once").is_none());
}

/// Full workspace: the upfront grants are pre-granted with no prompt and the background
/// acceptance gate runs the verify command before the run completes `accepted`.
#[test]
fn background_implementer_acceptance_runs_the_verify_command_and_settles_accepted() {
    run_gated_background_implementer("full", &[], true);
}

/// Ask workspace: the person answers one upfront card per lane (write, then shell) at launch,
/// before the child starts (TS `prepareHybridBackgroundRunGrants` under Ask).
#[test]
fn background_implementer_under_ask_shows_one_upfront_card_per_lane_before_the_child_starts() {
    run_gated_background_implementer(
        "ask",
        &["Allow writes for Tidy and verify", "Allow shell for Tidy and verify"],
        false,
    );
}

/// TS `wrapBackgroundNeedsAttentionApproval` around the acceptance host shell's
/// `requestApproval` (`subagent-background-bridge.ts` `acceptanceHostShell`): under Ask the
/// child's shell broker revokes the upfront grant at shutdown, so the background verify command
/// asks again. While the parent turn is live that card moves the durable run to
/// `needs_attention` and waits for the person (it used to be denied at once: the
/// needs-attention write lost its revision race with the gate's progress writes); allowing it
/// runs the verify command and the run settles `accepted`.
#[test]
fn background_verify_command_under_ask_waits_in_needs_attention_for_its_card() {
    use aiden_subagents::wire::{SubagentAcceptanceStatus, SubagentRunStateV2};
    let mut app =
        AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace").with_workspace_permission("ask"));
    app.finish_lm_studio_onboarding();
    let marker = "E2E ask verify background implementer child";
    let child = app.provider.enqueue_streamed_reply(marker).expect("enqueue child");
    let prompt = "Ask verify: ask an implementer to tidy the notes and verify.";
    let scenario = app
        .provider
        .enqueue_tool_scenario(ToolScenario {
            prompt: prompt.to_owned(),
            calls: vec![ScriptedCall {
                name: "subagent".to_owned(),
                arguments: object(aiden_json::json!({
                    "execution": "background",
                    "tasks": [{
                        "role": "implementer",
                        "label": "Tidy and verify",
                        "task": marker,
                        "acceptance": { "mode": "verified", "verify": { "command": "echo ok", "timeoutMs": 5000 }, "reviewRequired": false }
                    }]
                })),
            }],
            final_text: "unused: the parent's follow-up is held open below".to_owned(),
        })
        .expect("enqueue scenario");
    app.send_with_button(prompt);
    app.wait_until("upfront write card", |a| {
        a.has_text_containing("Allow writes for Tidy and verify") && a.button("Allow for run").is_some()
    });
    // The parent's follow-up completion (after the launch result) stays open, so the parent
    // turn is live while the background child verifies (TS publishes the card on its stream).
    let parent_follow_up = app.provider.enqueue_streamed_reply(prompt).expect("enqueue parent follow-up");
    app.click_button("Allow for run");
    app.wait_until("upfront shell card", |a| {
        a.has_text_containing("Allow shell for Tidy and verify") && a.button("Allow for run").is_some()
    });
    app.click_button("Allow for run");
    app.wait_until("child model request sent", |a| offered_tools(a, marker).is_some());
    child.push("Tidied the notes.");
    child.finish(false);

    let store = app.state().services.subagent_tools.run_store_v2.clone().expect("V2 run store");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
    let run_of = |rt: &tokio::runtime::Runtime| {
        rt.block_on(store.background_list())
            .ok()
            .and_then(|runs| runs.into_iter().find(|r| r.snapshot.label == "Tidy and verify"))
    };
    // The verify command's card: the run waits in needs-attention instead of failing closed.
    let waits = app.try_wait_until(20_000, &|a| {
        a.has_text_containing("Tidy and verify wants to run a full-host command")
            && a.has_text_containing("echo ok")
            && a.button("Allow once").is_some()
            && run_of(&rt).is_some_and(|r| r.snapshot.state == SubagentRunStateV2::NeedsAttention)
    });
    if !waits {
        let run = run_of(&rt);
        panic!("the verify card never waited in needs-attention; run: {run:?}");
    }
    let waiting = run_of(&rt).expect("run");
    assert_eq!(
        waiting.snapshot.activity.as_deref(),
        Some("Waiting for approval: Run acceptance verification command for Tidy and verify")
    );
    assert_eq!(waiting.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Pending));
    app.click_button("Allow once");
    app.wait_until("background run settles", |_| run_of(&rt).is_some_and(|r| r.snapshot.state.is_terminal()));
    let run = run_of(&rt).expect("run");
    assert_eq!(run.snapshot.state, SubagentRunStateV2::Completed, "report: {:?}", run.terminal_report);
    assert_eq!(run.snapshot.acceptance_status, Some(SubagentAcceptanceStatus::Accepted));
    assert!(
        run.events.iter().any(|e| e.state == SubagentRunStateV2::NeedsAttention),
        "the run passed through needs_attention: {:?}",
        run.events
    );
    // The desktop persists acceptance records through an ordered background writer.
    let record_of = |rt: &tokio::runtime::Runtime| {
        rt.block_on(store.get_acceptance_record(&run.snapshot.run_id))
            .ok()
            .flatten()
            .filter(|r| r.status == SubagentAcceptanceStatus::Accepted)
    };
    app.wait_until("accepted record saved", |_| record_of(&rt).is_some());
    assert_eq!(record_of(&rt).expect("acceptance record saved").verify_exit_code, Some(0));
    parent_follow_up.push("The gated helper finished.");
    parent_follow_up.finish(false);
    app.wait_until("parent turn settles", |a| a.has_text_containing("The gated helper finished."));
    assert!(scenario.state().error.is_none(), "{:?}", scenario.state().error);
}

//! What stands between the model and an effect in `aiden run`: hooks, the folder's access, and a
//! second model that is asked for its opinion.

use super::*;

const DENY: &str = "Not with this folder.";

/// Adds a second provider, which only the advisor asks.
fn critic(sandbox: &Sandbox, steps: Vec<StepFn>) -> MockProviderServer {
    let critic = MockProviderServer::start(false);
    for step in steps {
        critic.push_step(step);
    }
    let file = sandbox.agent_dir.join("models.json");
    let mut models = aiden_json::parse(&fs::read_to_string(&file).unwrap()).unwrap();
    let mut second = at(&models, "providers/fake").clone();
    second.as_object_mut().unwrap().insert("baseUrl", Value::from(format!("{}/v1", critic.base_url)));
    models
        .as_object_mut()
        .unwrap()
        .get_mut("providers")
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert("critic", second);
    atomic_json(&file, &models).unwrap();
    critic
}

fn ask_critic() -> StepFn {
    call_tool("advisor", json!({ "providerId": "critic", "modelId": "plain" }))
}

/// What the model was told about its last call.
fn told(sandbox: &Sandbox, request: usize) -> String {
    let request = sandbox.request(request);
    aiden_json::to_string(at(&request, "messages").as_array().unwrap().last().unwrap())
}

/// rust-only: a reviewer the task names gives one opinion, and sees neither a credential nor the open
/// call (advisor-runtime.ts:627-860)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_reviewer_gives_one_opinion() {
    let sandbox = Sandbox::new(vec![ask_critic(), ask_critic(), reply("Done.")]);
    let critic = critic(&sandbox, vec![reply("Check the edge cases.")]);
    let secret = "sk-proj-0123456789abcdefABCDEF0123456789";
    let task = format!("Ask critic/plain about this. The key is {secret}");
    let ended = finish(sandbox.start_with(&MODEL, Start { task: Some(&task), ..Start::default() }).await).await;
    assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "Done.\n"), "{}", ended.stderr);
    assert_eq!(critic.request_count(), 1);
    let asked = aiden_json::to_string(&critic.request_bodies()[0]);
    assert!(asked.contains("tool-free advisor") && asked.contains("Ask critic/plain about this."), "{asked}");
    assert!(!asked.contains(secret) && !asked.contains("tool_calls"), "{asked}");
    let first = told(&sandbox, 1);
    assert!(first.contains("Advisor transfer notice") && first.contains("Check the edge cases."), "{first}");
    assert!(told(&sandbox, 2).contains("limited to one consultation"));
}

/// rust-only: a consultation that fails is an answer the model works with, not the end of the run
/// (advisor-runtime.ts:643-650, 700-707, 868-875)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_advisor_that_cannot_answer_does_not_end_the_run() {
    let cases = [
        (json!({}), "did not name both exact reviewer IDs"),
        (json!({ "providerId": "critic", "modelId": "gone" }), "The selected advisor model is unavailable."),
        (json!({ "providerId": "critic", "modelId": "plain" }), "The advisor could not return usable guidance."),
    ];
    for (arguments, answer) in cases {
        let sandbox = Sandbox::new(vec![call_tool("advisor", arguments), reply("Done.")]);
        let _critic = critic(&sandbox, vec![fail("401 Unauthorized", "Bad key")]);
        let ended = sandbox.run(&MODEL).await;
        assert_eq!((ended.code, ended.stdout.as_str()), (Some(0), "Done.\n"), "{answer}: {}", ended.stderr);
        assert!(told(&sandbox, 1).contains(answer), "{answer}: {}", told(&sandbox, 1));
    }
}

/// rust-only: a hook that refuses the advisor keeps the chat from the second provider
/// (daemon-chats.ts:1012-1060)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hook_can_keep_the_chat_from_a_second_provider() {
    let sandbox = Sandbox::new(vec![ask_critic(), reply("Done.")]);
    let critic = critic(&sandbox, Vec::new());
    sandbox.approve_hooks(hook_decision("PreToolUse", &json!({ "decision": "block", "reason": DENY }))).await;
    let ended = sandbox.run(&MODEL).await;
    assert_eq!(ended.code, Some(0), "{}", ended.stderr);
    assert!(told(&sandbox, 1).contains(DENY), "{}", told(&sandbox, 1));
    assert_eq!(critic.request_count(), 0);
}

/// rust-only: a command does not run once the folder's access went while its hook ran
/// (daemon-chats.ts:1054)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_does_not_run_after_access_went_during_its_hook() {
    let sandbox = Sandbox::new(vec![run_shell("touch ran"), reply("Done.")]);
    let state = sandbox.root.join("state");
    let list = state.join("workspaces.json");
    let revoke = format!("sed 's/\"full\"/\"none\"/' '{0}' > '{0}.new' && mv '{0}.new' '{0}'", list.display());
    sandbox.approve_hooks(hook("PreToolUse", &revoke)).await;
    let ended = sandbox.run(&[&MODEL[..], &["--state-dir", state.to_str().unwrap()]].concat()).await;
    assert!(fs::read_to_string(&list).unwrap().contains("\"none\""), "the hook took the access away");
    assert!(!sandbox.work.join("ran").exists());
    assert_eq!(ended.code, Some(1), "{}", ended.stdout);
    assert!(ended.stderr.contains("full workspace access"), "{}", ended.stderr);
    assert_eq!(sandbox.provider.request_count(), 1);
}

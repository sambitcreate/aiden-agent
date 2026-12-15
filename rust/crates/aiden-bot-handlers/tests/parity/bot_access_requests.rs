//! port-of: main/handlers/bot-access-requests.test.ts

use std::sync::{Arc, Mutex};

use aiden_bot_handlers::bot_access_requests::{
    BOT_ANSWER_ACCESS_REQUEST_CHANNEL, BotAccessRequestAnswerResponse, BotAccessRequestHandlerPort,
    register_bot_access_request_handlers,
};
use aiden_bot_handlers::ipc::{BotHandlerRegistry, IpcResult};
use aiden_bot_runtime::bot_access_requests::{
    BotAccessAnswerOutcome, BotAccessGrant, BotAccessRequestInput, BotAccessRequests, create_bot_access_requests,
};
use aiden_bot_runtime::contracts::{BotAccessChoice, BotAccessTarget};
use aiden_bot_runtime::error::BotError;
use aiden_bots::plans::{AccessIdentity, BotAccessAuthorization};
use aiden_json::json;
use aiden_shared::bots::access_requests::BotAccessChoice as SharedAccessChoice;
use async_trait::async_trait;
use pretty_assertions::assert_eq;

fn to_runtime_choice(choice: SharedAccessChoice) -> BotAccessChoice {
    match choice {
        SharedAccessChoice::NotNow => BotAccessChoice::NotNow,
        SharedAccessChoice::Once => BotAccessChoice::Once,
        SharedAccessChoice::Always => BotAccessChoice::Always,
    }
}

fn access_request_prompt() -> BotAccessRequestInput {
    BotAccessRequestInput {
        bot_id: "bot:a".to_owned(),
        tool_call_id: "access-call".to_owned(),
        logical_request_id: "logical-access".to_owned(),
        target: BotAccessTarget::Folder,
        label: "Taxes".to_owned(),
        place: Some("~/Documents/Taxes".to_owned()),
        why: "Prepare your return.".to_owned(),
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        approval_count: None,
        authorization: BotAccessAuthorization {
            policy_revision: "rev-1".to_owned(),
            inventory_revision: None,
            request_ids: vec!["run-1".to_owned()],
            target: BotAccessTarget::Folder,
            root: "/home/person/Documents/Taxes".to_owned(),
            identity: Some(AccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
            root_id: None,
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        },
        grant: Some(BotAccessGrant { folder_path: "/home/person/Documents/Taxes".to_owned(), root_id: None }),
        owner: None,
        signal: None,
    }
}

struct BridgePort {
    requests: BotAccessRequests,
    failure: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl BotAccessRequestHandlerPort for BridgePort {
    async fn answer(
        &self,
        bot_id: &str,
        wait_id: &str,
        choice: SharedAccessChoice,
    ) -> IpcResult<BotAccessRequestAnswerResponse> {
        let failure = self.failure.clone();
        let result = self
            .requests
            .answer(
                bot_id,
                wait_id,
                to_runtime_choice(choice),
                Arc::new(move |_prompt, _choice| {
                    let failure = failure.clone();
                    Box::pin(async move {
                        if let Some(msg) = failure.lock().unwrap().clone() {
                            return Err(BotError::new(msg));
                        }
                        Ok(None)
                    })
                }),
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
        if result == BotAccessAnswerOutcome::Invalid {
            return Err("That answer doesn\u{2019}t match the card.".to_owned());
        }
        Ok(BotAccessRequestAnswerResponse {
            answered: result == BotAccessAnswerOutcome::Answered,
            saved_for_future: None,
        })
    }
}

async fn setup() -> (
    BotAccessRequests,
    BotHandlerRegistry,
    Arc<Mutex<Option<String>>>,
    tokio::task::JoinHandle<
        aiden_bot_runtime::error::BotResult<aiden_bot_runtime::bot_access_requests::BotAccessDecision>,
    >,
    String,
    String,
) {
    let requests = create_bot_access_requests();
    let failure = Arc::new(Mutex::new(None));
    let mut registry = BotHandlerRegistry::new();
    register_bot_access_request_handlers(
        &mut registry,
        Arc::new(BridgePort { requests: requests.clone(), failure: failure.clone() }),
    );
    let requests_for_task = requests.clone();
    let waiting = tokio::spawn(async move { requests_for_task.request(access_request_prompt()).await });
    tokio::task::yield_now().await;
    let card = requests.pending(None).into_iter().next().expect("pending card");
    (requests, registry, failure, waiting, card.bot_id, card.wait_id)
}

/// ts: desktop access answers reach the real bridge once, using the attempt id, never the logical request id
#[tokio::test]
async fn desktop_access_answers_reach_real_bridge_once_using_attempt_id() {
    let (_requests, registry, _failure, waiting, bot_id, wait_id) = setup().await;
    let input = json!({ "botId": bot_id, "waitId": wait_id, "choice": "always" });
    assert_eq!(
        registry
            .invoke_live(
                BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
                json!({ "botId": bot_id, "waitId": "logical-access", "choice": "always" })
            )
            .await
            .unwrap(),
        json!({ "answered": false })
    );
    assert_eq!(
        registry
            .invoke_live(
                BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
                json!({ "botId": "bot:other", "waitId": wait_id, "choice": "always" })
            )
            .await
            .unwrap(),
        json!({ "answered": false })
    );
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_ACCESS_REQUEST_CHANNEL, input.clone()).await.unwrap(),
        json!({ "answered": true })
    );
    let decision = waiting.await.unwrap().unwrap();
    assert_eq!(decision.choice, BotAccessChoice::Always);
    assert_eq!(decision.wait_id, wait_id);
    assert_eq!(
        registry.invoke_live(BOT_ANSWER_ACCESS_REQUEST_CHANNEL, input).await.unwrap(),
        json!({ "answered": false })
    );
}

/// ts: bots:answerAccessRequest rejects unknown choices, extra keys and invalid bounded ids before answering
#[tokio::test]
async fn answer_access_request_rejects_unknown_choices_extra_keys_and_invalid_ids() {
    let (requests, registry, _failure, waiting, bot_id, wait_id) = setup().await;
    let invalid_inputs = vec![
        json!(null),
        json!([]),
        json!("once"),
        json!({ "botId": bot_id, "waitId": wait_id, "choice": "allow" }),
        json!({ "botId": bot_id, "waitId": wait_id }),
        json!({ "botId": bot_id, "waitId": wait_id, "choice": "always", "grant": {} }),
        json!({ "botId": bot_id, "waitId": wait_id, "choice": "always", "authorization": {} }),
        json!({ "botId": "", "waitId": wait_id, "choice": "always" }),
        json!({ "botId": "../other", "waitId": wait_id, "choice": "always" }),
        json!({ "botId": "a".repeat(161), "waitId": wait_id, "choice": "always" }),
        json!({ "botId": bot_id, "waitId": "a".repeat(65), "choice": "always" }),
        json!({ "botId": bot_id, "waitId": "../card", "choice": "always" }),
        json!({ "botId": bot_id, "waitId": "", "choice": "always" }),
    ];
    for invalid in invalid_inputs {
        let err = registry.invoke_live(BOT_ANSWER_ACCESS_REQUEST_CHANNEL, invalid).await.unwrap_err();
        assert!(err.contains("Invalid bot"), "unexpected error: {err}");
    }
    assert_eq!(requests.pending(None).len(), 1);
    registry
        .invoke_live(
            BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
            json!({ "botId": bot_id, "waitId": wait_id, "choice": "not_now" }),
        )
        .await
        .unwrap();
    waiting.await.unwrap().unwrap();
}

/// ts: an invalid answer throws the card message; a failed grant preserves the card for retry
#[tokio::test]
async fn invalid_answer_throws_card_message_and_failed_grant_preserves_card() {
    let (requests, registry, failure, waiting, bot_id, wait_id) = setup().await;
    *failure.lock().unwrap() = Some("This Bot's access changed. Ask for access again.".to_owned());
    let err = registry
        .invoke_live(
            BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
            json!({ "botId": bot_id, "waitId": wait_id, "choice": "always" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("This Bot's access changed"), "unexpected: {err}");
    assert_eq!(requests.pending(None).first().map(|c| c.wait_id.as_str()), Some(wait_id.as_str()));
    *failure.lock().unwrap() = None;
    registry
        .invoke_live(
            BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
            json!({ "botId": bot_id, "waitId": wait_id, "choice": "not_now" }),
        )
        .await
        .unwrap();
    waiting.await.unwrap().unwrap();

    let whole = create_bot_access_requests();
    let mut prompt = access_request_prompt();
    prompt.target = BotAccessTarget::WholeMac;
    prompt.label = "your whole Mac".to_owned();
    prompt.place = None;
    prompt.grant = None;
    prompt.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
    prompt.authorization = BotAccessAuthorization {
        policy_revision: "rev-1".to_owned(),
        request_ids: vec!["run-1".to_owned()],
        target: BotAccessTarget::WholeMac,
        root: "/".to_owned(),
        identity: None,
        root_id: None,
        inventory_revision: None,
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Once],
    };
    let whole_for_task = whole.clone();
    let asked = tokio::spawn(async move { whole_for_task.request(prompt).await });
    tokio::task::yield_now().await;
    let mut whole_registry = BotHandlerRegistry::new();
    register_bot_access_request_handlers(
        &mut whole_registry,
        Arc::new(BridgePort { requests: whole.clone(), failure: Arc::new(Mutex::new(None)) }),
    );
    let whole_wait_id = whole.pending(None)[0].wait_id.clone();
    let err = whole_registry
        .invoke_live(
            BOT_ANSWER_ACCESS_REQUEST_CHANNEL,
            json!({ "botId": "bot:a", "waitId": whole_wait_id, "choice": "always" }),
        )
        .await
        .unwrap_err();
    assert!(err.contains("doesn\u{2019}t match the card"), "unexpected: {err}");
    assert_eq!(whole.pending(None).len(), 1);
    whole
        .answer("bot:a", &whole_wait_id, BotAccessChoice::NotNow, Arc::new(|_, _| Box::pin(async { Ok(None) })), None)
        .await
        .unwrap();
    asked.await.unwrap().unwrap();
}

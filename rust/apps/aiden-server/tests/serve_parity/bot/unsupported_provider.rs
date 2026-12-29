//! A Bot whose model comes from a provider that this app can't send to.

use aiden_schedule::types::ScheduledRunResult;
use aiden_server::serve_parity::state::{atomic_json, read_json_value};
use serde_json::json;

use crate::serve_parity::bot::routine_turns::{Host, TASK};
use crate::serve_parity::bot::setup::{Ticked, create_custom_bot};
use crate::serve_parity::support::temp_dir;

const WHY: &str = "Mistral doesn't work in this version of Aiden yet. Choose another provider.";

/// rust-only: the npm CLI talks to Mistral, this server doesn't. The Bot and its routine say so, and
/// its choice is kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_bot_and_its_routine_say_that_their_provider_does_not_work_here() {
    let tmp = temp_dir();
    let mut host = Host::open(tmp.path()).await;
    let file = host.dir.join("models.json");
    let mut models = read_json_value(&file, json!(null)).unwrap();
    // The Bot chooses its model while Mistral is reached through a gateway.
    models["providers"]["mistral"] = models["providers"]["cli-test"].clone();
    atomic_json(&file, &models).unwrap();
    let ticked = Ticked { provider: "Mistral", others: &["Schedules"], ..Ticked::default() };
    host.bot_id = create_custom_bot(&host.bots, "Bert", "Help", &ticked).await;
    models["providers"]["mistral"] = json!({ "apiKey": "mistral-key" });
    atomic_json(&file, &models).unwrap();
    let saved = ["get".to_owned(), host.bot_id.clone()];
    let before = host.bots.command(&saved).await.unwrap();

    let refused = host.bots.send_durable(&host.bot_id, "Hello", None, None).await.unwrap_err();
    assert!(refused.contains(WHY), "{refused}");
    let scheduler = host.scheduler();
    drop(scheduler.run_now(TASK, None).await);
    let runs = scheduler.store.runs(TASK, 5).await;
    assert_ne!(runs[0].result, ScheduledRunResult::Success, "{runs:?}");
    assert!(runs[0].error.as_deref().is_some_and(|error| error.contains(WHY)), "{runs:?}");
    assert_eq!(host.asked(), 0, "nothing reached a model");
    assert_eq!(host.bots.command(&saved).await.unwrap(), before, "its choice stays");
    host.close().await;
}

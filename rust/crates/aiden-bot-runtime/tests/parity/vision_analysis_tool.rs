//! port-of: main/services/vision-analysis-tool.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bot_runtime::bot_tool_assembly::{
    BotImageAttachment, VisionAnalysisAuthority, VisionDependencies, VisionRuntimeBinding, bot_image_reference,
    inspect_image_tool,
};
use aiden_json::Object;
use aiden_pi_ai::Content;

const IMAGE: &str = "IMAGE_BYTES";

/// What the saved companion model answers.
type Answer = Arc<dyn Fn() -> Result<String, String> + Send + Sync>;

#[derive(Default)]
struct Calls {
    resolutions: AtomicUsize,
    revalidations: AtomicUsize,
    usage: Mutex<Vec<serde_json::Value>>,
}

fn tool(calls: &Arc<Calls>, answer: Answer) -> Arc<dyn AgentTool> {
    let (revalidating, resolving, recording) = (Arc::clone(calls), Arc::clone(calls), Arc::clone(calls));
    inspect_image_tool(
        vec![BotImageAttachment {
            id: "upload/path?private".to_owned(),
            name: bot_image_reference(IMAGE),
            mime_type: "image/png".to_owned(),
            data: IMAGE.to_owned(),
        }],
        VisionAnalysisAuthority { provider_id: "vision-provider".to_owned(), model_id: "vision-model".to_owned() },
        Arc::new(move || {
            revalidating.revalidations.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        }),
        VisionDependencies {
            resolve_runtime: Arc::new(move |_provider, _model, _signal| {
                resolving.resolutions.fetch_add(1, Ordering::SeqCst);
                let answer = Arc::clone(&answer);
                Box::pin(async move {
                    Ok(VisionRuntimeBinding {
                        supports_images: true,
                        complete: Arc::new(move |_content, _signal| {
                            let answer = answer();
                            Box::pin(async move { answer })
                        }),
                    })
                })
            }),
            record_usage: Arc::new(move |record| recording.usage.lock().unwrap().push(record)),
        },
    )
}

async fn ask(
    tool: &Arc<dyn AgentTool>,
    image_ref: &str,
    question: &str,
    signal: CancelSignal,
) -> Result<AgentToolResult, ToolFailure> {
    let mut arguments = Object::new();
    arguments.insert("imageRef", image_ref.into());
    arguments.insert("question", question.into());
    tool.execute("call", arguments, signal, ToolUpdates::default()).await
}

fn text(result: &AgentToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|part| match part {
            Content::Text(text) => Some(text.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// ts: image references are opaque, bounded, and resolved only from the current generation
#[tokio::test]
async fn image_references_are_opaque_bounded_and_resolved_only_from_the_current_generation() {
    let calls = Arc::new(Calls::default());
    let tool = tool(&calls, Arc::new(|| Ok("A red receipt is visible.".to_owned())));
    assert_eq!(tool.name(), "inspect_image");
    let alias = bot_image_reference(IMAGE);
    let opaque = alias.strip_prefix("image_").expect("an image reference");
    assert!(!opaque.is_empty() && opaque.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));

    let missing = ask(&tool, "image_from_another_chat", "What is shown?", CancelSignal::new()).await.unwrap();
    assert!(text(&missing).contains("not an image in this conversation"));
    assert_eq!(calls.resolutions.load(Ordering::SeqCst), 0);

    let first = ask(&tool, &alias, " What is shown? ", CancelSignal::new()).await.unwrap();
    let repeated = ask(&tool, &alias, "What is shown?", CancelSignal::new()).await.unwrap();
    assert_eq!(text(&first), "A red receipt is visible.");
    assert_eq!(text(&repeated), text(&first));
    assert_eq!(calls.resolutions.load(Ordering::SeqCst), 1, "the same inspection is answered once");
    assert_eq!(calls.revalidations.load(Ordering::SeqCst), 2, "checked before resolving and before the request");
}

/// ts: image inspection propagates cancellation instead of turning revocation into model-visible text
#[tokio::test]
async fn image_inspection_propagates_cancellation_instead_of_turning_revocation_into_model_visible_text() {
    let calls = Arc::new(Calls::default());
    let signal = CancelSignal::new();
    let stop = signal.clone();
    let stopped = tool(
        &calls,
        Arc::new(move || {
            stop.cancel();
            Err("Bot access changed.".to_owned())
        }),
    );
    let outcome = ask(&stopped, &bot_image_reference(IMAGE), "What is shown?", signal).await;
    let ToolFailure(reason) = outcome.expect_err("a stopped call never answers the model");
    assert!(reason.contains("cancelled"), "{reason}");

    // Any other failure is answered in plain words, without what the provider said.
    let broken = tool(&calls, Arc::new(|| Err("401 from https://private.example".to_owned())));
    let answered = ask(&broken, &bot_image_reference(IMAGE), "What is shown?", CancelSignal::new()).await.unwrap();
    assert_eq!(text(&answered), "Image inspection could not be completed. Check the Bot's image model and try again.");
    assert!(calls.usage.lock().unwrap().iter().all(|record| record["source"] == "vision"));
}

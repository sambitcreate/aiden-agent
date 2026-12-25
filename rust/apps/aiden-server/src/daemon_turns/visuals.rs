//! `render_artifact` and `render_ui` in a served chat
//! (`packages/cli/src/extensions/artifacts.ts:64-215`): what one turn draws goes on its reply.

use std::sync::Arc;

use aiden_agent_core::validate::validate_tool_arguments;
use aiden_genui_core::host_libraries::generative_ui_library_directory;
use aiden_genui_core::snapshot_core::CancelSignal;
use aiden_json::{Object, Value, json};
use aiden_pi_ai::types::{Tool, ToolCall};
use aiden_remote_host::visuals::{
    BrowserFinder, ServerArtifactsOptions, ServerArtifactsTools, ServerVisualCollector, VisualRenderer,
};
use tokio_util::sync::CancellationToken;

use super::{DaemonChats, GenerationTimelineProjector, ToolCallExecution};

/// How a visual becomes a picture; tests replace both halves.
#[derive(Clone, Default)]
pub struct VisualDrawing {
    /// Looks for the browser that draws. `None` looks at the fixed paths.
    pub find_browser: Option<BrowserFinder>,
    /// Draws one page. `None` runs the browser.
    pub render: Option<VisualRenderer>,
}

/// The visuals of one turn.
pub(super) struct TurnVisuals {
    collected: ServerVisualCollector,
    tools: Arc<ServerArtifactsTools>,
}

impl TurnVisuals {
    /// Adds what the turn drew to the reply `message_id`, finished or not.
    pub(super) fn on_reply(
        &self,
        chat_id: &str,
        message_id: &str,
        mut message: Object,
        timeline: &GenerationTimelineProjector,
    ) -> Value {
        let fields = self.collected.message_fields(chat_id, message_id, |raw| timeline.public_tool_call_id(raw));
        for (key, value) in &fields {
            message.insert(key.as_str(), value.clone());
        }
        Value::Object(message)
    }

    /// Answers a call of either tool, or `None` for any other tool.
    pub(super) async fn answer(
        &self,
        chat_id: &str,
        tc: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<Option<ToolCallExecution>, String> {
        let Some(tool) = declarations().into_iter().find(|tool| tool.name == tc.name) else { return Ok(None) };
        let arguments = match validate_tool_arguments(&tool.name, &tool.parameters, &tc.arguments, None) {
            Ok(arguments) => arguments,
            Err(error) => return Ok(Some(ToolCallExecution::err(error))),
        };
        let text = |key: &str| arguments.get(key).and_then(Value::as_str).map(str::to_owned);
        let (title, layout) = (text("title").unwrap_or_default(), text("layout"));
        if tool.name == "render_ui" {
            let markup = text("markup").unwrap_or_default();
            return Ok(Some(match self.tools.render_ui(chat_id, &tc.id, &title, &markup, layout.as_deref()) {
                Ok(drawn) => answered(drawn.text, json!({ "title": drawn.title, "shown": drawn.shown })),
                Err(error) => ToolCallExecution::err(error),
            }));
        }
        let signal = CancelSignal::new();
        let (stopping, stopped) = (signal.clone(), cancel.clone());
        let watch = tokio::spawn(async move {
            stopped.cancelled().await;
            stopping.abort();
        });
        let (tools, chat_id, tool_call_id) = (Arc::clone(&self.tools), chat_id.to_owned(), tc.id.clone());
        let html = text("html").unwrap_or_default();
        let drawn = tokio::task::spawn_blocking(move || {
            tools.render_artifact(&chat_id, &tool_call_id, &title, &html, layout.as_deref(), Some(signal))
        })
        .await;
        watch.abort();
        Ok(Some(match drawn.map_err(|error| error.to_string())? {
            Ok(drawn) => answered(
                drawn.text,
                json!({ "path": drawn.path.to_string_lossy().as_ref(), "title": drawn.title, "shown": drawn.shown }),
            ),
            Err(error) => ToolCallExecution::err(error),
        }))
    }
}

fn answered(text: String, details: Value) -> ToolCallExecution {
    ToolCallExecution { details: Some(details), ..ToolCallExecution::ok(text) }
}

/// Both tools as the model sees them.
pub(super) fn declarations() -> [Tool; 2] {
    let title = json!({ "type": "string", "minLength": 1, "maxLength": 120 });
    let layout = json!({ "anyOf": [{ "type": "string", "const": "column" }, { "type": "string", "const": "wide" }] });
    [
        Tool {
            name: "render_artifact".to_owned(),
            description: "Draw an HTML visualization (offline Chart.js, Plotly and KaTeX) in the person's app. This server draws it once as a still picture when it has a browser; the result says whether the person sees it.".to_owned(),
            parameters: json!({
                "type": "object",
                "required": ["title", "html"],
                "properties": {
                    "title": title.clone(),
                    "html": { "type": "string", "minLength": 1, "maxLength": 524_288 },
                    "layout": layout.clone(),
                },
            }),
            constrained_sampling: None,
        },
        Tool {
            name: "render_ui".to_owned(),
            description: "Draw a visual with Aiden's native component catalog (Aiden UI Markup). On this server the person's app shows it as its text rendering, with charts as tables.".to_owned(),
            parameters: json!({
                "type": "object",
                "required": ["title", "markup"],
                "properties": {
                    "title": title,
                    "layout": layout,
                    "markup": { "type": "string", "minLength": 1, "maxLength": 400_000 },
                },
            }),
            constrained_sampling: None,
        },
    ]
}

impl DaemonChats {
    /// What one turn of `chat_id` draws with; the chat's earlier visuals count towards its limit.
    pub(super) fn turn_visuals(&self, chat_id: &str) -> TurnVisuals {
        let chat = self.chat_store.get(chat_id).ok().flatten();
        let messages = chat.as_ref().and_then(|chat| chat.get("messages")).and_then(Value::as_array);
        let visuals = |message: &Value| message.get("uiVisuals").and_then(Value::as_array).map_or(0, Vec::len);
        let collected = ServerVisualCollector::new(messages.into_iter().flatten().map(visuals).sum());
        let options = ServerArtifactsOptions {
            library_dir: generative_ui_library_directory(),
            visuals: Some(collected.clone()),
            find_browser: self.visual_drawing.find_browser.clone(),
            render: self.visual_drawing.render.clone(),
            library_cache: None,
        };
        TurnVisuals { collected, tools: Arc::new(ServerArtifactsTools::new(self.state_dir.clone(), options)) }
    }
}

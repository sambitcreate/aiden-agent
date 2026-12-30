//! port-of: main/services/tool-output-store.test.ts

//! Durable tool outputs (`main/services/tool-output-context.ts`).
//!
//! A tool marked as a private-output source is executed with a sink: when it discards an oversized
//! result it can retain the full text first and leave a `read_tool_output` handle in the preview.
//! The generation's `read_tool_output` reads only handles that belong to this chat, this scope and
//! one of this generation's tool names.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};

use crate::tool_output_store::{MAX_STORED_TOOL_OUTPUT_CHARS, ToolOutputError, ToolOutputStore, head_chars};

/// The maximum stored characters are enforced by the store.
pub use crate::tool_output_store::MAX_STORED_TOOL_OUTPUT_CHARS as RETAINED_OUTPUT_LIMIT;

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub(crate) fn is_high_surrogate(unit: u16) -> bool {
    (unit & 0xfc00) == 0xd800
}

pub(crate) fn is_low_surrogate(unit: u16) -> bool {
    (unit & 0xfc00) == 0xdc00
}

/// `truncateMiddle(text, limit, marker)`: keep both ends, never split a surrogate pair.
pub fn truncate_middle(text: &str, limit: usize, marker: &dyn Fn(usize) -> String) -> String {
    let total = utf16_len(text);
    if total <= limit {
        return text.to_owned();
    }
    let budget = limit.saturating_sub(utf16_len(&marker(total)));
    let mut head = budget.div_ceil(2);
    let mut tail = budget - head;
    let units: Vec<u16> = text.encode_utf16().collect();
    if head > 0 && is_high_surrogate(units[head - 1]) {
        head -= 1;
    }
    if tail > 0 && is_low_surrogate(units[total - tail]) {
        tail -= 1;
    }
    let head_text = String::from_utf16_lossy(&units[..head]);
    let tail_text = if tail > 0 { String::from_utf16_lossy(&units[total - tail..]) } else { String::new() };
    format!("{head_text}{}{tail_text}", marker(total - head - tail))
}

/// A retention sink installed for one tool execution (`context.run({ save }, ...)`).
pub type OutputSink = Arc<dyn Fn(&str) -> Result<String, ToolOutputError> + Send + Sync>;

/// `boundedToolOutput(text, limit)` with no sink: the middle is cut and no handle is disclosed.
pub fn bounded_tool_output_without_sink(text: &str, limit: usize) -> String {
    bounded_tool_output(text, limit, None)
}

/// What a cut result says when nothing kept the rest.
pub(crate) const NOT_RETAINED: &str = "no retained output available";

/// `retainToolOutputInSink`: keeps the full text and says how to read it.
pub(crate) fn retained_in_sink(text: &str, sink: &OutputSink) -> Option<String> {
    let kept = head_chars(text, MAX_STORED_TOOL_OUTPUT_CHARS);
    let handle = sink(kept).ok()?;
    Some(format!(
        "read the full text with read_tool_output handle={handle}; offsets are UTF-16 characters. Retained {} of {} characters, for up to 7 days subject to storage limits",
        utf16_len(kept),
        utf16_len(text)
    ))
}

/// `boundedToolOutput(text, limit)`: retain the full text when a sink exists, then cut the middle.
pub fn bounded_tool_output(text: &str, limit: usize, sink: Option<&OutputSink>) -> String {
    let total = utf16_len(text);
    if total <= limit {
        return text.to_owned();
    }
    let retained = sink.and_then(|sink| retained_in_sink(text, sink)).unwrap_or_else(|| NOT_RETAINED.to_owned());
    truncate_middle(text, limit, &|omitted| {
        format!("\n[Output truncated: {omitted} of {total} characters omitted from the middle; {retained}.]\n")
    })
}

/// One part of a tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolContent {
    /// Text.
    Text(String),
    /// A raster image as canonical base64.
    Image {
        /// The media type.
        mime_type: String,
        /// Base64 of the bytes.
        data: String,
    },
}

/// `AgentToolResult`: content parts plus opaque details.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOutput {
    /// The parts.
    pub content: Vec<ToolContent>,
    /// `details` (null in every ported case).
    pub details: Option<Value>,
    /// The exact structured content an MCP tool returned, when it fits its budget.
    pub structured_content: Option<Value>,
}

impl ToolOutput {
    /// A one-part text result.
    pub fn text(text: impl Into<String>) -> Self {
        Self { content: vec![ToolContent::Text(text.into())], details: None, structured_content: None }
    }

    /// The concatenated text parts.
    pub fn joined_text(&self) -> String {
        self.content
            .iter()
            .filter_map(|part| match part {
                ToolContent::Text(text) => Some(text.as_str()),
                ToolContent::Image { .. } => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A tool function: `(callId, args, sink) -> result`.
pub type ToolFn = Arc<dyn Fn(&str, &Value, Option<&OutputSink>) -> Result<ToolOutput, ToolOutputError> + Send + Sync>;

/// `AgentTool`: a named tool with the fields a generation declares.
#[derive(Clone)]
pub struct RetainedTool {
    /// `name`.
    pub name: String,
    /// `label`.
    pub label: String,
    /// `description`.
    pub description: String,
    /// `parameters`.
    pub parameters: Value,
    /// `markToolOutputSource(tool)`: a private-output source.
    pub source: bool,
    /// `execute`.
    pub execute: ToolFn,
}

impl std::fmt::Debug for RetainedTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RetainedTool").field("name", &self.name).field("source", &self.source).finish_non_exhaustive()
    }
}

impl RetainedTool {
    /// A tool whose output is retained when it spills (like `run_command`).
    pub fn new(
        name: impl Into<String>,
        label: impl Into<String>,
        source: bool,
        execute: impl Fn(&str, &Value) -> Result<ToolOutput, ToolOutputError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            description: String::new(),
            parameters: Value::Object(Object::new()),
            source,
            execute: Arc::new(move |call, args, _sink| execute(call, args)),
        }
    }

    /// A source-marked tool (a private-output producer other than `run_command`).
    pub fn marked(mut self) -> Self {
        self.source = true;
        self
    }
}

/// `createDurableToolOutputs` options.
pub struct DurableToolOutputsOptions {
    /// The generation's tools.
    pub tools: Vec<Arc<RetainedTool>>,
    /// The retained-output store.
    pub store: Arc<ToolOutputStore>,
    /// The chat the generation belongs to.
    pub chat_id: String,
    /// The caller's authority scope hash.
    pub scope: String,
    /// A fresh authority check before every save/read.
    pub assert_current: Arc<dyn Fn() -> Result<(), ToolOutputError> + Send + Sync>,
    /// The current generation check.
    pub is_current: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// `DurableToolOutputs`: the wrapped tools and the reader.
pub struct DurableToolOutputs {
    tools: Vec<Arc<RetainedTool>>,
    options: Arc<DurableToolOutputsOptions>,
    adopted: Mutex<HashMap<usize, Arc<RetainedTool>>>,
    tool_names: Arc<Mutex<HashSet<String>>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DurableToolOutputs {
    /// `createDurableToolOutputs(options)`.
    pub fn new(options: DurableToolOutputsOptions) -> Self {
        let options = Arc::new(options);
        let tool_names = Arc::new(Mutex::new(options.tools.iter().map(|tool| tool.name.clone()).collect()));
        let mut wrapped: Vec<Arc<RetainedTool>> = options.tools.iter().map(|tool| wrap(&options, tool)).collect();
        wrapped.push(reader(&options, tool_names.clone()));
        Self { tools: wrapped, options, adopted: Mutex::new(HashMap::new()), tool_names }
    }

    /// The generation's tools, ending with `read_tool_output`.
    pub fn tools(&self) -> &[Arc<RetainedTool>] {
        &self.tools
    }

    /// `adopt(late)`: the same wrapper for the same input tool; never the reader's name.
    pub fn adopt(&self, late: &[Arc<RetainedTool>]) -> Vec<Arc<RetainedTool>> {
        let mut out = Vec::new();
        for tool in late {
            if tool.name == READ_TOOL_OUTPUT {
                continue;
            }
            let key = Arc::as_ptr(tool) as usize;
            let mut adopted = lock(&self.adopted);
            let wrapper = adopted
                .entry(key)
                .or_insert_with(|| {
                    lock(&self.tool_names).insert(tool.name.clone());
                    wrap(&self.options, tool)
                })
                .clone();
            out.push(wrapper);
        }
        out
    }
}

fn wrap(options: &Arc<DurableToolOutputsOptions>, tool: &Arc<RetainedTool>) -> Arc<RetainedTool> {
    let inner = tool.clone();
    let options = options.clone();
    let retains = inner.name == "run_command" || inner.source;
    let name = inner.name.clone();
    Arc::new(RetainedTool {
        name: inner.name.clone(),
        label: inner.label.clone(),
        description: inner.description.clone(),
        parameters: inner.parameters.clone(),
        source: inner.source,
        execute: Arc::new(move |call, args, _outer| {
            let sink: Option<OutputSink> = retains.then(|| sink_for(&options, &name));
            (inner.execute)(call, args, sink.as_ref())
        }),
    })
}

fn reader(options: &Arc<DurableToolOutputsOptions>, tool_names: Arc<Mutex<HashSet<String>>>) -> Arc<RetainedTool> {
    let options = options.clone();
    Arc::new(RetainedTool {
        name: READ_TOOL_OUTPUT.to_owned(),
        label: READ_TOOL_OUTPUT_LABEL.to_owned(),
        description: READ_TOOL_OUTPUT_DESCRIPTION.to_owned(),
        parameters: read_tool_output_parameters(),
        source: false,
        execute: Arc::new(move |_call, args, _sink| read_window(&options, &tool_names, args).map(ToolOutput::text)),
    })
}

/// The reader's name.
pub const READ_TOOL_OUTPUT: &str = "read_tool_output";
const READ_TOOL_OUTPUT_LABEL: &str = "Read retained output";
const READ_TOOL_OUTPUT_DESCRIPTION: &str = "Read a bounded text window from an oversized tool result previously retained in this chat. Handles expire and require unchanged workspace and connector access. Never accepts a filesystem path.";

/// `Type.Object({ handle, offset?, length? })`.
fn read_tool_output_parameters() -> Value {
    aiden_json::json!({
        "type": "object",
        "properties": {
            "handle": { "type": "string" },
            "offset": { "type": "integer", "minimum": 0 },
            "length": { "type": "integer", "minimum": 1, "maximum": 8_000 },
        },
        "required": ["handle"],
    })
}

/// `read_tool_output.execute`: fresh authority, a bounded window, then authority again.
fn read_window(
    options: &DurableToolOutputsOptions,
    tool_names: &Mutex<HashSet<String>>,
    args: &Value,
) -> Result<String, ToolOutputError> {
    (options.assert_current)()?;
    let handle =
        args.get("handle").and_then(Value::as_str).ok_or(ToolOutputError::Message("Invalid output window."))?;
    let offset = match args.get("offset") {
        None | Some(Value::Null) => 0usize,
        Some(Value::Number(n)) if n.fract() == 0.0 && *n >= 0.0 && *n <= 9_007_199_254_740_991.0 => *n as usize,
        _ => return Err(ToolOutputError::Message("Invalid output window.")),
    };
    let length = match args.get("length") {
        None | Some(Value::Null) => 8_000usize,
        Some(Value::Number(n)) if n.fract() == 0.0 && *n >= 1.0 && *n <= 8_000.0 => *n as usize,
        _ => return Err(ToolOutputError::Message("Invalid output window.")),
    };
    let names = lock(tool_names).clone();
    let text = options.store.read(&options.chat_id, &options.scope, &names, handle, offset, length)?;
    (options.assert_current)()?;
    if !(options.is_current)() {
        return Err(ToolOutputError::Message("Tool output access changed."));
    }
    Ok(text)
}

/// The retention sink for one tool (`context.run({ save }, ...)`): authority first, then `store.put`.
fn sink_for(options: &Arc<DurableToolOutputsOptions>, tool_name: &str) -> OutputSink {
    let options = options.clone();
    let name = tool_name.to_owned();
    Arc::new(move |text: &str| {
        (options.assert_current)()?;
        options.store.put(&options.chat_id, &options.scope, &name, text, &*options.is_current)
    })
}

/// `createDurableToolOutputs` for the host's [`ToolSpec`](crate::seam::ToolSpec) catalog: a
/// retention sink for each output source (`run_command`, marked tools) and the generation's
/// `read_tool_output`, which reads only handles from this chat, this scope and the allowed tools.
pub struct ToolOutputRetention {
    options: Arc<DurableToolOutputsOptions>,
    tool_names: Arc<Mutex<HashSet<String>>>,
}

impl ToolOutputRetention {
    /// Retention for one generation. `options.tools` is unused here; call [`Self::allow_tools`].
    pub fn new(options: DurableToolOutputsOptions) -> Self {
        let tool_names = Arc::new(Mutex::new(options.tools.iter().map(|tool| tool.name.clone()).collect()));
        Self { options: Arc::new(options), tool_names }
    }

    /// The sink a retaining tool passes to [`bounded_tool_output`].
    pub fn sink(&self, tool_name: &str) -> OutputSink {
        sink_for(&self.options, tool_name)
    }

    /// Lets `read_tool_output` read handles retained by these tools (the generation's tool names).
    /// The reader can never allow itself.
    pub fn allow_tools<'a>(&self, names: impl IntoIterator<Item = &'a str>) {
        let mut allowed = lock(&self.tool_names);
        allowed.extend(names.into_iter().filter(|name| *name != READ_TOOL_OUTPUT).map(str::to_owned));
    }

    /// `read_tool_output` as a [`ToolSpec`](crate::seam::ToolSpec) (`declarePiRuntimeReplay(..., "safe")`).
    pub fn read_tool_output_spec(&self) -> crate::seam::ToolSpec {
        let options = self.options.clone();
        let tool_names = self.tool_names.clone();
        let mut spec = crate::seam::ToolSpec::new(
            READ_TOOL_OUTPUT,
            Arc::new(move |call, signal| {
                if signal.is_some_and(|signal| signal.aborted()) {
                    return Err(crate::seam::ToolError::aborted());
                }
                let text = read_window(&options, &tool_names, &call.arguments)
                    .map_err(|error| crate::seam::ToolError::new(error.to_string()))?;
                if signal.is_some_and(|signal| signal.aborted()) {
                    return Err(crate::seam::ToolError::aborted());
                }
                Ok(crate::seam::ToolResult::text(text))
            }),
        );
        spec.label = READ_TOOL_OUTPUT_LABEL.to_owned();
        spec.description = READ_TOOL_OUTPUT_DESCRIPTION.to_owned();
        spec.parameters = read_tool_output_parameters();
        spec.replay = Some(crate::seam::ReplayPolicy::Safe);
        spec
    }
}

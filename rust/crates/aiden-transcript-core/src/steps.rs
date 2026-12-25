//! `renderer/lib/agent-steps.ts`: activity rows, reasoning labels and the deterministic turn
//! summary. Copy is verbatim; the `copy_parity` test compares the tables with the TS ones.

use aiden_protocol::{AgentStep, AgentStepStatus, AgentToolStep, GenerationTimeline, GenerationTimelineStatus};

use crate::timeline::{GENERATE_IMAGE_TOOL_NAME, as_tool, is_live_status};

/// The tone an activity row is drawn with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityTone {
    /// Ordinary progress.
    Normal,
    /// Needs attention (approval, denial, cancellation).
    Warning,
    /// Failed.
    Error,
}

/// `ActivityLine`: a feed row split into a verb and the (model-authored, plain-text) object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityLine {
    /// The legible verb.
    pub verb: String,
    /// The object it acted on.
    pub object: Option<String>,
    /// Row tone.
    pub tone: ActivityTone,
    /// Set while a tool call exists but has not started executing (`stage: "preparing"`).
    pub preparing: bool,
}

impl ActivityLine {
    fn new(verb: impl Into<String>, object: Option<String>, tone: ActivityTone) -> Self {
        Self { verb: verb.into(), object, tone, preparing: false }
    }
}

/// `VERBS`: tool name to (active, complete) verb, in TS order.
pub const VERBS: [(&str, &str, &str); 42] = [
    ("read_file", "Reading", "Read"),
    ("list_dir", "Listing", "Listed"),
    ("glob", "Searching files", "Searched files"),
    ("grep", "Grepping", "Grepped"),
    ("write_file", "Writing", "Wrote"),
    ("edit_file", "Editing", "Edited"),
    ("run_command", "Running", "Ran"),
    ("web_search", "Searching the web", "Searched the web"),
    ("generate_image", "Generating image", "Generated image"),
    ("schedule_task", "Scheduling", "Scheduled"),
    ("edit_automation", "Editing automation", "Edited automation"),
    ("computer_use", "Using computer", "Used computer"),
    ("computer", "Using its computer", "Used its computer"),
    ("computer_shell", "Running in its computer", "Ran in its computer"),
    ("browser", "Loading browser tools", "Loaded browser tools"),
    ("browser_status", "Checking browser", "Checked browser"),
    ("browser_open", "Opening browser", "Opened browser"),
    ("browser_close", "Closing browser tab", "Closed browser tab"),
    ("browser_navigate", "Navigating browser", "Navigated browser"),
    ("browser_resize", "Resizing browser", "Resized browser"),
    ("browser_set_appearance", "Setting browser appearance", "Set browser appearance"),
    ("browser_snapshot", "Inspecting browser", "Inspected browser"),
    ("browser_click", "Clicking in browser", "Clicked in browser"),
    ("browser_type", "Typing in browser", "Typed in browser"),
    ("browser_press", "Pressing browser keys", "Pressed browser keys"),
    ("browser_scroll", "Scrolling browser", "Scrolled browser"),
    ("browser_evaluate", "Evaluating page", "Evaluated page"),
    ("browser_wait_for", "Waiting for page", "Waited for page"),
    ("browser_recording_start", "Starting browser recording", "Started browser recording"),
    ("browser_recording_stop", "Stopping browser recording", "Stopped browser recording"),
    ("device_list", "Listing simulators", "Listed simulators"),
    ("device_open", "Opening simulator", "Opened simulator"),
    ("device_screenshot", "Taking simulator screenshot", "Took simulator screenshot"),
    ("device_close", "Closing simulator", "Closed simulator"),
    ("vcc_recall", "Recalling chat history", "Recalled chat history"),
    ("compact_context", "Compacting context", "Compacted context"),
    ("delete_file", "Deleting", "Deleted"),
    ("move_file", "Moving", "Moved"),
    ("web_fetch", "Fetching web page", "Fetched web page"),
    ("agent_subagents", "Running subagents", "Ran subagents"),
    ("agent_tool", "Using an agent tool", "Used an agent tool"),
    ("agent_context_rebuilt", "Starting a fresh agent session", "Started a fresh agent session"),
];

/// `ACTION_VERBS`: `<tool>:<label>` to (active, complete) verb.
pub const ACTION_VERBS: [(&str, &str, &str); 1] =
    [("check_back:Set check-back", "Setting a check-back", "Will check back")];

/// `TALLIED_TOOLS`: tools the summary counts by name.
pub const TALLIED_TOOLS: [&str; 11] = [
    "read_file",
    "grep",
    "glob",
    "list_dir",
    "run_command",
    "write_file",
    "edit_file",
    "web_search",
    "web_fetch",
    "computer_use",
    "compact_context",
];

/// Curated image model display names, `<provider>/<id>` to name
/// (`renderer/shared/image-generation/catalog.ts`, `CURATED_REPLICATE_IMAGE_MODELS` then
/// `CURATED_FAL_IMAGE_MODELS`). Display-only; the `copy_parity` test keeps it in step.
pub const CURATED_IMAGE_MODEL_NAMES: [(&str, &str); 51] = [
    ("replicate/black-forest-labs/flux-3-image", "FLUX.3"),
    ("replicate/black-forest-labs/flux-2-max", "FLUX.2 Max"),
    ("replicate/black-forest-labs/flux-2-pro", "FLUX.2 Pro"),
    ("replicate/black-forest-labs/flux-2-flex", "FLUX.2 Flex"),
    ("replicate/black-forest-labs/flux-kontext-max", "FLUX Kontext Max"),
    ("replicate/black-forest-labs/flux-1.1-pro-ultra", "FLUX 1.1 Pro Ultra"),
    ("replicate/black-forest-labs/flux-schnell", "FLUX Schnell"),
    ("replicate/google/nano-banana-2.1", "Nano Banana 2.1"),
    ("replicate/google/nano-banana-pro", "Nano Banana Pro"),
    ("replicate/google/imagen-4-ultra", "Imagen 4 Ultra"),
    ("replicate/google/imagen-4-fast", "Imagen 4 Fast"),
    ("replicate/openai/gpt-image-2", "GPT Image 2"),
    ("replicate/openai/gpt-image-2.5-flare", "GPT Image 2.5 Flare"),
    ("replicate/bytedance/seedream-5-pro", "Seedream 5 Pro"),
    ("replicate/bytedance/seedream-4.5", "Seedream 4.5"),
    ("replicate/xai/grok-imagine-image-2", "Grok Imagine 2"),
    ("replicate/ideogram-ai/ideogram-4-5", "Ideogram 4.5"),
    ("replicate/ideogram-ai/ideogram-v4-turbo", "Ideogram 4 Turbo"),
    ("replicate/recraft-ai/recraft-v4.1-pro", "Recraft 4.1 Pro"),
    ("replicate/qwen/qwen-image-2-pro", "Qwen Image 2 Pro"),
    ("replicate/qwen/qwen-image-edit-2511", "Qwen Image Edit 2511"),
    ("replicate/tencent/hunyuan-image-3", "Hunyuan Image 3"),
    ("replicate/luma/photon", "Luma Photon"),
    ("replicate/minimax/image-01", "MiniMax Image 01"),
    ("replicate/bria/fibo", "Bria FIBO"),
    ("replicate/stability-ai/stable-diffusion-3.5-large", "Stable Diffusion 3.5 Large"),
    ("replicate/nvidia/sana", "NVIDIA Sana"),
    ("fal/blackforestlabs/flux-3/text-to-image", "FLUX.3"),
    ("fal/fal-ai/flux-2-max", "FLUX.2 Max"),
    ("fal/fal-ai/flux-2-pro", "FLUX.2 Pro"),
    ("fal/fal-ai/flux-2/klein/9b", "FLUX.2 Klein 9B"),
    ("fal/fal-ai/flux-pro/kontext/max/text-to-image", "FLUX Kontext Max"),
    ("fal/fal-ai/flux/schnell", "FLUX Schnell"),
    ("fal/google/nano-banana-2.1", "Nano Banana 2.1"),
    ("fal/fal-ai/nano-banana-pro", "Nano Banana Pro"),
    ("fal/openai/gpt-image-2", "GPT Image 2"),
    ("fal/openai/gpt-image-2.5/flare/text-to-image", "GPT Image 2.5 Flare"),
    ("fal/bytedance/seedream/v5/pro/text-to-image", "Seedream 5 Pro"),
    ("fal/bytedance/seedream/v5/flash/text-to-image", "Seedream 5 Flash"),
    ("fal/xai/grok-imagine-image/v2.0/text-to-image", "Grok Imagine 2"),
    ("fal/ideogram/v4.5", "Ideogram 4.5"),
    ("fal/fal-ai/recraft/v4.1/pro/text-to-image", "Recraft 4.1 Pro"),
    ("fal/alibaba/qwen-image-3/text-to-image", "Qwen Image 3"),
    ("fal/microsoft/mai-image-2.5-pro", "MAI Image 2.5 Pro"),
    ("fal/meta/muse-image/text-to-image", "Muse Image"),
    ("fal/krea/v2/large/text-to-image", "Krea 2 Large"),
    ("fal/fal-ai/hunyuan-image/v3/instruct/text-to-image", "Hunyuan Image 3"),
    ("fal/fal-ai/kling-image/v3/text-to-image", "Kling Image 3"),
    ("fal/bria/fibo-gen-1.5/text-to-image", "Bria FIBO"),
    ("fal/fal-ai/stable-diffusion-v35-large", "Stable Diffusion 3.5 Large"),
    ("fal/fal-ai/minimax/image-01", "MiniMax Image 01"),
];

/// `IMAGE_GENERATION_PROVIDER_IDS` with their display names.
pub const IMAGE_GENERATION_PROVIDERS: [(&str, &str); 3] =
    [("openrouter", "OpenRouter"), ("replicate", "Replicate"), ("fal", "fal")];

fn verbs(tool_name: &str, label: &str) -> Option<(&'static str, &'static str)> {
    let action = format!("{tool_name}:{label}");
    ACTION_VERBS
        .iter()
        .find(|(key, _, _)| *key == action)
        .or_else(|| VERBS.iter().find(|(name, _, _)| *name == tool_name))
        .map(|(_, active, complete)| (*active, *complete))
}

fn image_model_parts(target: Option<&str>) -> Option<(&'static str, String)> {
    let target = target?;
    let slash = target.find('/')?;
    let provider = &target[..slash];
    let id = &target[slash + 1..];
    if slash == 0 || id.is_empty() {
        return None;
    }
    let (_, provider_name) = IMAGE_GENERATION_PROVIDERS.iter().find(|(p, _)| *p == provider)?;
    let name = CURATED_IMAGE_MODEL_NAMES
        .iter()
        .find(|(key, _)| *key == target)
        .map(|(_, name)| (*name).to_owned())
        .unwrap_or_else(|| id.rsplit('/').next().unwrap_or(id).to_owned());
    Some((provider_name, name))
}

/// `imageGenerationModelName`: the curated name, else the model id's last segment.
pub fn image_generation_model_name(target: Option<&str>) -> Option<String> {
    image_model_parts(target).map(|(_, name)| name)
}

/// `imageGenerationModelLabel`: "Provider · Model".
pub fn image_generation_model_label(target: Option<&str>) -> Option<String> {
    image_model_parts(target).map(|(provider, name)| format!("{provider} · {name}"))
}

fn plural(count: usize, singular: &str, plural_form: Option<&str>) -> String {
    let word = if count == 1 {
        singular.to_owned()
    } else {
        plural_form.map_or_else(|| format!("{singular}s"), str::to_owned)
    };
    format!("{count} {word}")
}

fn non_empty(value: Option<&aiden_protocol::JsString>) -> Option<&str> {
    value.map(|v| v.as_str()).filter(|v| !v.is_empty())
}

/// `isActiveStep`.
pub fn is_active_step(step: &AgentStep) -> bool {
    match step {
        AgentStep::Thinking(thinking) => thinking.finished_at.is_none(),
        AgentStep::Tool(tool) => is_live_status(tool.status),
    }
}

/// `formatThinkingDuration`: "briefly", "for 4s", "for 1m 5s", "for 2m".
pub fn format_thinking_duration(duration_ms: Option<f64>) -> String {
    let Some(duration_ms) = duration_ms.filter(|d| *d >= 2_000.0) else { return "briefly".to_owned() };
    let seconds = aiden_json::js_round(duration_ms / 1_000.0);
    if seconds < 60.0 {
        return format!("for {}s", aiden_json::js_number_to_string(seconds));
    }
    let minutes = (seconds / 60.0).floor();
    let remainder = seconds % 60.0;
    if remainder != 0.0 {
        format!("for {}m {}s", aiden_json::js_number_to_string(minutes), aiden_json::js_number_to_string(remainder))
    } else {
        format!("for {}m", aiden_json::js_number_to_string(minutes))
    }
}

fn thinking_total(steps: &[&AgentStep]) -> f64 {
    steps
        .iter()
        .map(|step| match step {
            AgentStep::Thinking(thinking) => thinking.duration_ms.unwrap_or(0.0),
            AgentStep::Tool(_) => 0.0,
        })
        .sum()
}

/// `reasoningActivityLabel`: "Thinking" while active, then "Thought …".
pub fn reasoning_activity_label(timeline: Option<&GenerationTimeline>, active: bool) -> String {
    if active {
        return "Thinking".to_owned();
    }
    let duration = timeline.map(|t| thinking_total(&t.steps.iter().collect::<Vec<_>>())).filter(|d| *d != 0.0);
    format!("Thought {}", format_thinking_duration(duration))
}

fn step_object(step: &AgentToolStep) -> Option<String> {
    if step.tool_name == GENERATE_IMAGE_TOOL_NAME {
        if step.status == AgentStepStatus::Running {
            return None;
        }
        let model = image_generation_model_name(step.target.as_ref().map(|t| t.as_str()));
        let parts: Vec<String> = [non_empty(step.detail.as_ref()).map(str::to_owned), model.filter(|m| !m.is_empty())]
            .into_iter()
            .flatten()
            .collect();
        return (!parts.is_empty()).then(|| parts.join(" · "));
    }
    if step.tool_name == "grep"
        && let (Some(detail), Some(target)) = (non_empty(step.detail.as_ref()), non_empty(step.target.as_ref()))
    {
        return Some(format!("{detail} in {target}"));
    }
    step.detail.as_ref().or(step.target.as_ref()).map(|v| v.as_str().to_owned())
}

/// `isStoppedByUser`: a tool call the person ended with Stop, not named by a claim check.
pub fn is_stopped_by_user(timeline: &GenerationTimeline, step: &AgentStep) -> bool {
    let AgentStep::Tool(tool) = step else { return false };
    tool.status == AgentStepStatus::Cancelled
        && tool.stopped_by_user == Some(true)
        && !timeline.claim_check.as_ref().is_some_and(|check| check.step_ids.contains(&tool.id))
}

/// `activityLine(step, { stoppedByUser })`.
pub fn activity_line(step: &AgentStep, stopped_by_user: bool) -> ActivityLine {
    let tool = match step {
        AgentStep::Thinking(thinking) => {
            return if thinking.finished_at.is_none() {
                ActivityLine::new("Thinking", None, ActivityTone::Normal)
            } else {
                ActivityLine::new("Thought", Some(format_thinking_duration(thinking.duration_ms)), ActivityTone::Normal)
            };
        }
        AgentStep::Tool(tool) => tool,
    };
    let object = step_object(tool);
    let label = tool.label.as_str();
    let verbs = verbs(&tool.tool_name, label);
    match tool.status {
        AgentStepStatus::Pending => ActivityLine {
            verb: "Preparing".to_owned(),
            object: Some(label.to_owned()),
            tone: ActivityTone::Normal,
            preparing: true,
        },
        AgentStepStatus::Running => {
            ActivityLine::new(verbs.map_or(label, |(active, _)| active), object, ActivityTone::Normal)
        }
        AgentStepStatus::Completed => {
            ActivityLine::new(verbs.map_or(label, |(_, complete)| complete), object, ActivityTone::Normal)
        }
        AgentStepStatus::AwaitingApproval => {
            ActivityLine::new(format!("{label} needs approval"), object, ActivityTone::Warning)
        }
        AgentStepStatus::Failed => ActivityLine::new(format!("{label} failed"), object, ActivityTone::Error),
        AgentStepStatus::Blocked => ActivityLine::new(format!("{label} denied"), object, ActivityTone::Warning),
        AgentStepStatus::Cancelled => {
            if stopped_by_user {
                ActivityLine::new(format!("{label} stopped"), object, ActivityTone::Normal)
            } else {
                ActivityLine::new(format!("{label} cancelled"), object, ActivityTone::Warning)
            }
        }
    }
}

/// `activityLineText`: the flattened row text, for accessible names and tests.
pub fn activity_line_text(step: &AgentStep, stopped_by_user: bool) -> String {
    let line = activity_line(step, stopped_by_user);
    match line.object.filter(|o| !o.is_empty()) {
        Some(object) => format!("{} {object}", line.verb),
        None => line.verb,
    }
}

/// `activityIssueCount`.
pub fn activity_issue_count(timeline: &GenerationTimeline) -> usize {
    timeline
        .steps
        .iter()
        .filter(|step| {
            as_tool(step).is_some_and(|tool| {
                matches!(tool.status, AgentStepStatus::Failed | AgentStepStatus::Blocked | AgentStepStatus::Cancelled)
            }) && !is_stopped_by_user(timeline, step)
        })
        .count()
}

/// `activityTrailNeedsAttention`.
pub fn activity_trail_needs_attention(timeline: &GenerationTimeline) -> bool {
    timeline.status == GenerationTimelineStatus::Running
        || timeline.claim_check.is_some()
        || activity_issue_count(timeline) > 0
}

/// `isCompactContextOnly`: a trail that is exactly one compaction.
pub fn is_compact_context_only(steps: &[AgentStep]) -> bool {
    matches!(steps, [AgentStep::Tool(only)] if only.tool_name == "compact_context")
}

fn count_tools(steps: &[&AgentStep], names: &[&str]) -> usize {
    steps.iter().filter_map(|s| as_tool(s)).filter(|tool| names.contains(&tool.tool_name.as_str())).count()
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `summarizeActivity`: "Explored 8 files, 4 searches, ran 1 command".
pub fn summarize_activity(timeline: &GenerationTimeline) -> String {
    let running = timeline.status == GenerationTimelineStatus::Running;
    let tool_steps: Vec<&AgentToolStep> = timeline.steps.iter().filter_map(as_tool).collect();
    let skipped: Vec<&AgentToolStep> =
        tool_steps.iter().copied().filter(|step| step.status == AgentStepStatus::Blocked).collect();
    let steps: Vec<&AgentStep> = timeline
        .steps
        .iter()
        .filter(|step| match step {
            AgentStep::Thinking(_) => true,
            AgentStep::Tool(tool) => {
                tool.status != AgentStepStatus::Blocked && tool.status != AgentStepStatus::AwaitingApproval
            }
        })
        .collect();

    if tool_steps.is_empty() {
        if steps.is_empty() {
            return if running { "Working" } else { "No activity" }.to_owned();
        }
        let thinking = thinking_total(&steps);
        return if running {
            "Thinking".to_owned()
        } else {
            format!("Thought {}", format_thinking_duration(Some(thinking)))
        };
    }

    let files = count_tools(&steps, &["read_file"]);
    let searches = count_tools(&steps, &["grep", "glob"]);
    let directories = count_tools(&steps, &["list_dir"]);
    let commands = count_tools(&steps, &["run_command"]);
    let changes = count_tools(&steps, &["write_file", "edit_file"]);
    let web = count_tools(&steps, &["web_search"]);
    let pages = count_tools(&steps, &["web_fetch"]);
    let mac = count_tools(&steps, &["computer_use"]);
    let compactions = count_tools(&steps, &["compact_context"]);
    let other = steps
        .iter()
        .filter_map(|s| as_tool(s))
        .filter(|tool| !TALLIED_TOOLS.contains(&tool.tool_name.as_str()))
        .count();
    let skipped_noun = if skipped.iter().all(|step| step.tool_name == "run_command") {
        "command"
    } else if skipped.iter().all(|step| step.tool_name == "write_file" || step.tool_name == "edit_file") {
        "file change"
    } else {
        "action"
    };

    let explored: Vec<String> = [
        (files > 0).then(|| plural(files, "file", None)),
        (searches > 0).then(|| plural(searches, "search", Some("searches"))),
        (directories > 0).then(|| plural(directories, "directory", Some("directories"))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let clauses: Vec<String> = [
        (changes > 0)
            .then(|| format!("{} {}", if running { "editing" } else { "edited" }, plural(changes, "file", None))),
        (commands > 0)
            .then(|| format!("{} {}", if running { "running" } else { "ran" }, plural(commands, "command", None))),
        (web > 0).then(|| plural(web, "web search", Some("web searches"))),
        (pages > 0).then(|| plural(pages, "web page", None)),
        (mac > 0).then(|| plural(mac, "Computer Use action", None)),
        (compactions > 0).then(|| if running { "compacting context" } else { "compacted context" }.to_owned()),
        (other > 0).then(|| plural(other, "tool call", None)),
        (!skipped.is_empty()).then(|| format!("skipped {}", plural(skipped.len(), skipped_noun, None))),
    ]
    .into_iter()
    .flatten()
    .collect();

    if !explored.is_empty() {
        let lead = format!("{} {}", if running { "Exploring" } else { "Explored" }, explored.join(", "));
        return std::iter::once(lead).chain(clauses).collect::<Vec<_>>().join(", ");
    }
    let Some((first, rest)) = clauses.split_first() else {
        return if running { "Waiting for approval" } else { "No activity" }.to_owned();
    };
    std::iter::once(capitalize_first(first)).chain(rest.iter().cloned()).collect::<Vec<_>>().join(", ")
}

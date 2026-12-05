//! `renderer/shared/claim-check.ts`: narrow false-success detection from renderer-safe
//! evidence only. A later acknowledgement suppresses only the failed action it names.
//!
//! The TS patterns are JavaScript regexes with the `u` flag, where `\b` and `\w` are ASCII and
//! `\s` is ECMAScript whitespace; [`js_pattern`] rewrites them to the same classes.

use std::sync::LazyLock;

use aiden_protocol::{
    AgentStepStatus, AgentToolStep, GenerationClaimCheck, GenerationTimeline, GenerationTimelineStatus,
};
use regex::Regex;

use crate::timeline::as_tool;

/// The most step ids one claim check names.
pub const MAX_CLAIM_CHECK_STEPS: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StepKind {
    File,
    Command,
    Computer,
    Schedule,
    Connector,
}

const JS_SPACE: &str =
    r"[\t\n\x0B\x0C\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";

/// Rewrite a JavaScript `u`-flag pattern to Rust's regex dialect with the same classes.
fn js_pattern(pattern: &str, flags: &str) -> Option<Regex> {
    let body = pattern.replace(r"\s", JS_SPACE).replace(r"\b", r"(?-u:\b)").replace(r"\w", "[0-9A-Za-z_]");
    let mut prefix = String::from("(?");
    if flags.contains('i') {
        prefix.push('i');
    }
    if flags.contains('m') {
        prefix.push('m');
    }
    let full = if prefix.len() > 2 { format!("{prefix}){body}") } else { body };
    Regex::new(&full).ok()
}

/// `(kind, pattern, flags)`: `None` kind is a generic claim. Verbatim from TS `SUCCESS_PATTERNS`.
const SUCCESS_PATTERNS: [(Option<StepKind>, &str, &str); 9] = [
    (None, r"^(?:[-*]\s*)?(?:all\s+)?done\b", "im"),
    (
        None,
        r"\b(?:the\s+)?(?:task|request|work|fix|implementation)\s+(?:is|was|has been)\s+(?:now\s+)?(?:done|complete|completed|finished|fixed|implemented|resolved)\b",
        "i",
    ),
    (
        None,
        r"\b(?:i|we)(?:['’]ve| have)?\s+(?:successfully\s+)?(?:completed|finished|fixed|implemented|resolved)\s+(?:the\s+)?(?:task|request|work|change|fix|issue|implementation)\b",
        "i",
    ),
    (
        Some(StepKind::File),
        r"\b(?:i|we)(?:['’]ve| have)?\s+(?:successfully\s+)?(?:updated|created|saved|applied|wrote|edited|fixed|implemented)\s+(?:it|them|(?:the\s+)?(?:files?|changes?|fix|docs?|code|config(?:uration)?))\b",
        "i",
    ),
    (
        Some(StepKind::File),
        r"^(?:[-*]\s*)?(?:changes?|files?|docs?|code|config(?:uration)?)\s+(?:successfully\s+)?(?:updated|created|saved|fixed|applied|completed)\b",
        "im",
    ),
    (
        Some(StepKind::Command),
        r"\b(?:tests?|checks?|build|lint|type[- ]?check|command)\s+(?:all\s+)?(?:pass(?:ed|es)?|succeeded|completed|finished)\b",
        "i",
    ),
    (
        Some(StepKind::Command),
        r"\b(?:i|we)(?:['’]ve| have)?\s+(?:successfully\s+)?ran\s+(?:the\s+)?(?:tests?|checks?|build|lint|type[- ]?check|command)\b",
        "i",
    ),
    (
        Some(StepKind::Schedule),
        r"\b(?:i|we)(?:['’]ve| have)?\s+(?:successfully\s+)?(?:scheduled|created|paused|resumed|removed)\s+(?:the\s+)?(?:scheduled\s+)?task\b",
        "i",
    ),
    (
        Some(StepKind::Computer),
        r"\b(?:i|we)(?:['’]ve| have)?\s+(?:successfully\s+)?(?:opened|clicked|typed|selected|dragged|scrolled)\s+(?:it|the\s+(?:app|button|field|window|item|page))\b",
        "i",
    ),
];

const FAILURE_MARKER: &str =
    r"(?:fail(?:ed|ure)?|blocked|denied|cancelled|canceled|unable to|could not|couldn't|did not|didn't|not)";

fn acknowledgement_action(kind: StepKind) -> &'static str {
    match kind {
        StepKind::File => {
            r"(?:edit(?:ed|ing)?|writ(?:e|ten|ing)|updat(?:e|ed|ing)|sav(?:e|ed|ing)|appl(?:y|ied|ying)|files?|changes?|docs?|code|config(?:uration)?)"
        }
        StepKind::Command => r"(?:tests?|checks?|build|lint|type[- ]?check|commands?|run|execution)",
        StepKind::Computer => {
            r"(?:computer|mac|app|browser|page|button|field|window|click|typ(?:e|ed|ing)|drag|scroll|selection?)"
        }
        StepKind::Schedule => r"(?:schedul(?:e|ed|ing)|tasks?|cron|run)",
        StepKind::Connector => r"(?:mcp|connector|tools?|calls?)",
    }
}

static SUCCESS: LazyLock<Vec<(Option<StepKind>, Regex)>> = LazyLock::new(|| {
    SUCCESS_PATTERNS.iter().filter_map(|(kind, pattern, flags)| Some((*kind, js_pattern(pattern, flags)?))).collect()
});

fn acknowledgement_patterns(kind: StepKind) -> Vec<Regex> {
    let action = acknowledgement_action(kind);
    [
        format!(r"\b{action}\b(?:\s+\w+){{0,3}}\s+\b{FAILURE_MARKER}\b"),
        format!(r"\b{FAILURE_MARKER}\b(?:\s+\w+){{0,3}}\s+\b{action}\b"),
        format!(
            r"\bno\s+(?:\w+\s+){{0,3}}{action}\b[^.!?\n]{{0,32}}\b(?:succeeded|completed|finished|updated|saved|applied|ran)\b"
        ),
    ]
    .iter()
    .filter_map(|p| js_pattern(p, "i"))
    .collect()
}

static ACKNOWLEDGEMENTS: LazyLock<Vec<(StepKind, Vec<Regex>)>> = LazyLock::new(|| {
    [StepKind::File, StepKind::Command, StepKind::Computer, StepKind::Schedule, StepKind::Connector]
        .into_iter()
        .map(|kind| (kind, acknowledgement_patterns(kind)))
        .collect()
});

fn consequential_step_kind(step: &AgentToolStep, is_connector_tool: &dyn Fn(&str) -> bool) -> Option<StepKind> {
    if !matches!(step.status, AgentStepStatus::Failed | AgentStepStatus::Blocked | AgentStepStatus::Cancelled) {
        return None;
    }
    match step.tool_name.as_str() {
        "write_file" | "edit_file" => Some(StepKind::File),
        "run_command" => Some(StepKind::Command),
        "computer_use" | "browser_click" | "browser_type" | "browser_press" | "browser_scroll" | "browser_evaluate" => {
            Some(StepKind::Computer)
        }
        "schedule_task" | "edit_automation" => Some(StepKind::Schedule),
        name => is_connector_tool(name).then_some(StepKind::Connector),
    }
}

fn last_acknowledgement_index(text: &str, kind: StepKind) -> Option<usize> {
    ACKNOWLEDGEMENTS
        .iter()
        .find(|(k, _)| *k == kind)
        .and_then(|(_, patterns)| patterns.iter().flat_map(|p| p.find_iter(text).map(|m| m.start())).max())
}

/// `detectUnverifiedSuccessClaim`. `is_connector_tool` answers from the generation's real MCP
/// tool identities (`ClaimCheckOptions.isConnectorTool`; `None` means no tool is a connector).
pub fn detect_unverified_success_claim(
    assistant_text: &str,
    timeline: &GenerationTimeline,
    is_connector_tool: Option<&dyn Fn(&str) -> bool>,
) -> Option<GenerationClaimCheck> {
    let never = |_: &str| false;
    let is_connector_tool = is_connector_tool.unwrap_or(&never);
    if timeline.status == GenerationTimelineStatus::Running {
        return None;
    }
    let claims: Vec<(Option<StepKind>, usize)> =
        SUCCESS.iter().flat_map(|(kind, p)| p.find_iter(assistant_text).map(move |m| (*kind, m.start()))).collect();
    let mut step_ids = Vec::new();
    for step in timeline.steps.iter().filter_map(as_tool) {
        let Some(kind) = consequential_step_kind(step, is_connector_tool) else { continue };
        let latest_claim =
            claims.iter().filter(|(k, _)| k.is_none() || *k == Some(kind)).map(|(_, index)| *index).max();
        let Some(latest_claim) = latest_claim else { continue };
        let acknowledged = last_acknowledgement_index(assistant_text, kind).is_some_and(|ack| ack > latest_claim);
        if !acknowledged {
            step_ids.push(step.id.clone());
            if step_ids.len() == MAX_CLAIM_CHECK_STEPS {
                break;
            }
        }
    }
    (!step_ids.is_empty()).then(|| GenerationClaimCheck { kind: "unverified_success".to_owned(), step_ids })
}

/// `attachClaimCheck`.
pub fn attach_claim_check(
    timeline: &GenerationTimeline,
    assistant_text: &str,
    is_connector_tool: Option<&dyn Fn(&str) -> bool>,
) -> GenerationTimeline {
    let mut out = timeline.clone();
    if let Some(check) = detect_unverified_success_claim(assistant_text, timeline, is_connector_tool) {
        out.claim_check = Some(check);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        assert_eq!(SUCCESS.len(), SUCCESS_PATTERNS.len());
        for (_, patterns) in ACKNOWLEDGEMENTS.iter() {
            assert_eq!(patterns.len(), 3);
        }
    }
}

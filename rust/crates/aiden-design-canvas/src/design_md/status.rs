//! The `DESIGN.md` sentence of the design-canvas status note (R5) and the draft offer (R6)
//! (`main/services/design-canvas/design-md/status.ts`).

use crate::design_md::lint_client::LintFailureStatus;
use crate::design_md::reader::DesignMdState;
use crate::design_md::support::is_safe_workspace_relative_path;

const MAX_NAMED_ROOTS: usize = 3;

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn quote_json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
}

fn reason_words(state: &DesignMdState) -> Option<&'static str> {
    match state {
        DesignMdState::Invalid { .. } => Some("outside the workspace or not a safe path"),
        DesignMdState::TooLarge { .. } => Some("too large"),
        DesignMdState::Unreadable { .. } => Some("unreadable"),
        DesignMdState::Failed { status, .. } => Some(match status {
            LintFailureStatus::TimedOut => "took too long",
            LintFailureStatus::LintFailed => "the linter failed",
            LintFailureStatus::LinterUnavailable => "the linter isn't available",
            LintFailureStatus::Busy => "the linter is busy",
        }),
        DesignMdState::Ok(_) | DesignMdState::Missing { .. } => None,
    }
}

fn part(app_root: &str, state: &DesignMdState) -> Option<String> {
    match state {
        DesignMdState::Ok(ok) => {
            if !is_safe_workspace_relative_path(&ok.path, Some(".md")) {
                return None;
            }
            Some(format!(
                "DESIGN.md: {} ({}, {})",
                quote_json_string(&ok.path),
                plural(ok.summary.errors, "error", "errors"),
                plural(ok.summary.warnings, "warning", "warnings"),
            ))
        }
        DesignMdState::Missing { .. } => Some(format!("No DESIGN.md for {}", quote_json_string(app_root))),
        other => reason_words(other)
            .map(|reason| format!("DESIGN.md for {} can't be checked ({reason})", quote_json_string(app_root))),
    }
}

/// R5: one sentence for the described roots; at most three are named and the rest counted.
pub fn design_md_status_sentence(entries: &[(&str, &DesignMdState)], more_in: usize, offer: Option<&str>) -> String {
    let mut parts = Vec::new();
    let mut more = more_in;
    for &(app_root, state) in entries {
        let text = if is_safe_workspace_relative_path(app_root, None) && parts.len() < MAX_NAMED_ROOTS {
            part(app_root, state)
        } else {
            None
        };
        if let Some(t) = text {
            parts.push(t);
        } else {
            more += 1;
        }
    }
    let mut sentences = Vec::new();
    if !parts.is_empty() {
        sentences.push(format!("{}.", parts.join("; ")));
    }
    if more > 0 {
        sentences.push(format!("…and {}.", plural(more, "more app", "more apps")));
    }
    if let Some(off) = offer
        && !off.is_empty()
    {
        sentences.push(off.to_owned());
    }
    sentences.join(" ")
}

/// R6: the once-per-app offer to draft a `DESIGN.md`, for a checked app root.
pub fn design_md_offer_sentence(app_root: &str) -> String {
    format!(
        "There's no DESIGN.md for {} yet. Before you design in it, ask the person once with ask_user_question: \"No DESIGN.md yet. Draft one from the app's current styles?\" On yes, call design_system with action draft, fill only the sections you have evidence for, list the rest under omitted, check it with design_system lint and content, then write it with write_file. On no, carry on without it and don't ask again.",
        quote_json_string(app_root)
    )
}

//! Hook proposal approval card review body
//! (`renderer/components/hook-proposal-approval.tsx`,
//! `renderer/components/hook-script-coverage.tsx`).

use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, ShapeExt, Type};
use rune::{El, col, row, text};

use crate::PendingApproval;

const WELL_RADIUS: f32 = RADII.composer - 16.0;

pub const HOOK_PROPOSAL_APPROVAL_FOOTER: &str = "Review this exact hook. Once saved, it runs on every matching event until you turn it off in Settings → Skills & Connectors → Hooks.";

const KNOWN_EVENTS: &[&str] = &[
    "PreToolUse",
    "PostToolUse",
    "UserPromptSubmit",
    "SessionStart",
    "SessionEnd",
    "PreCompact",
    "Stop",
    "WorktreeSetup",
];

const MATCHER_EVENTS: &[&str] = &["PreToolUse", "PostToolUse", "SessionStart"];

const TOP_KEYS: &[&str] = &[
    "kind",
    "action",
    "name",
    "scopeLabel",
    "warnings",
    "previous",
    "digestPrefix",
    "event",
    "matcher",
    "command",
    "timeoutSeconds",
    "async",
    "failClosed",
    "envAllow",
    "scriptFiles",
    "scriptCoverage",
];

const HOOK_KEYS: &[&str] = &["event", "matcher", "command", "timeoutSeconds", "async", "failClosed", "envAllow"];

#[derive(Debug, Clone, PartialEq)]
pub struct HookProposalHook {
    pub event: String,
    pub matcher: String,
    pub command: String,
    pub timeout_seconds: u32,
    pub r#async: bool,
    pub fail_closed: bool,
    pub env_allow: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HookProposalDetails {
    pub action: String,
    pub name: String,
    pub scope_label: String,
    pub warnings: Vec<String>,
    pub previous: Option<HookProposalHook>,
    pub digest_prefix: String,
    pub hook: HookProposalHook,
    pub script_files: Vec<String>,
    pub script_coverage: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HookProposalApproval {
    None,
    Valid(Box<HookProposalDetails>),
    Malformed,
}

fn has_forbidden_bidi_or_ctrl(s: &str, allow_newlines: bool) -> bool {
    s.chars().any(|c| {
        let code = u32::from(c);
        let is_bidi = matches!(
            code,
            0x061C | 0x200E | 0x200F | 0x202A..=0x202E | 0x2066..=0x2069
        );
        let is_ctrl = c.is_control() && !(allow_newlines && matches!(c, '\n' | '\r' | '\t'));
        is_bidi || is_ctrl
    })
}

fn clean_single_line(v: Option<&Value>, max: usize, allow_empty: bool) -> Option<String> {
    let s = v?.as_str()?;
    if (!allow_empty && s.trim().is_empty()) || s.chars().count() > max || has_forbidden_bidi_or_ctrl(s, false) {
        return None;
    }
    Some(s.to_owned())
}

fn parse_hook_fields(obj: &Object, max_timeout: u32) -> Option<HookProposalHook> {
    let event = obj.get("event")?.as_str()?;
    if !KNOWN_EVENTS.contains(&event) {
        return None;
    }
    let matcher = clean_single_line(obj.get("matcher"), 256, true)?;
    let command = obj.get("command")?.as_str()?;
    if command.trim().is_empty() || command.chars().count() > 4_096 || has_forbidden_bidi_or_ctrl(command, true) {
        return None;
    }
    let r#async = obj.get("async")?.as_bool()?;
    let fail_closed = obj.get("failClosed")?.as_bool()?;
    let timeout_f = obj.get("timeoutSeconds")?.as_f64()?;
    if !timeout_f.is_finite() || timeout_f.fract() != 0.0 || timeout_f < 1.0 {
        return None;
    }
    let timeout_seconds = timeout_f as u32;
    let limit = if r#async { 600 } else { max_timeout };
    if timeout_seconds > limit {
        return None;
    }
    let env_arr = obj.get("envAllow")?.as_array()?;
    let mut env_allow = Vec::with_capacity(env_arr.len());
    for item in env_arr {
        env_allow.push(clean_single_line(Some(item), 128, false)?);
    }
    Some(HookProposalHook {
        event: event.to_owned(),
        matcher,
        command: command.to_owned(),
        timeout_seconds,
        r#async,
        fail_closed,
        env_allow,
    })
}

pub fn inspect_hook_proposal(pending: &PendingApproval) -> HookProposalApproval {
    let is_hook_tool = pending.tool_name == "hooks";
    let Some(details_val) = pending.details.as_ref() else {
        return if is_hook_tool { HookProposalApproval::Malformed } else { HookProposalApproval::None };
    };
    let Some(obj) = details_val.as_object() else {
        return if is_hook_tool { HookProposalApproval::Malformed } else { HookProposalApproval::None };
    };
    let kind = obj.get("kind").and_then(Value::as_str);
    if kind != Some("hook-proposal") {
        return if is_hook_tool { HookProposalApproval::Malformed } else { HookProposalApproval::None };
    }

    match parse_hook_proposal_obj(obj) {
        Some(details) => HookProposalApproval::Valid(Box::new(details)),
        None => HookProposalApproval::Malformed,
    }
}

fn parse_hook_proposal_obj(obj: &Object) -> Option<HookProposalDetails> {
    if obj.keys().any(|k| !TOP_KEYS.contains(&k.as_str())) {
        return None;
    }
    let action = obj.get("action")?.as_str()?;
    if !matches!(action, "create" | "update" | "delete") {
        return None;
    }
    let name = clean_single_line(obj.get("name"), 120, false)?;
    let scope_label = clean_single_line(obj.get("scopeLabel"), 200, false)?;
    let digest_prefix = clean_single_line(obj.get("digestPrefix"), 64, false)?;
    let hook = parse_hook_fields(obj, 120)?;

    let warnings_arr = obj.get("warnings")?.as_array()?;
    let mut warnings = Vec::with_capacity(warnings_arr.len());
    for w in warnings_arr {
        warnings.push(clean_single_line(Some(w), 500, false)?);
    }

    let previous = match obj.get("previous") {
        None | Some(Value::Null) => {
            if action == "update" {
                return None;
            }
            None
        }
        Some(prev_val) => {
            if action != "update" {
                return None;
            }
            let prev_obj = prev_val.as_object()?;
            if prev_obj.keys().any(|k| !HOOK_KEYS.contains(&k.as_str())) {
                return None;
            }
            Some(parse_hook_fields(prev_obj, 120)?)
        }
    };

    let script_files = match obj.get("scriptFiles") {
        None => Vec::new(),
        Some(v) => {
            let arr = v.as_array()?;
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(clean_single_line(Some(item), 512, false)?);
            }
            out
        }
    };

    let script_coverage = match obj.get("scriptCoverage") {
        None => None,
        Some(v) => {
            let s = v.as_str()?;
            if s != "partial" {
                return None;
            }
            Some(s.to_owned())
        }
    };

    Some(HookProposalDetails {
        action: action.to_owned(),
        name,
        scope_label,
        warnings,
        previous,
        digest_prefix,
        hook,
        script_files,
        script_coverage,
    })
}

#[must_use]
pub fn hook_proposal_headline(details: &HookProposalDetails) -> &'static str {
    match details.action.as_str() {
        "update" => "Change this hook?",
        "delete" => "Delete this hook?",
        _ => "Add this hook?",
    }
}

fn event_uses_matcher(event: &str) -> bool {
    MATCHER_EVENTS.contains(&event)
}

fn matcher_label(matcher: &str) -> String {
    if matcher.is_empty() { "Everything".to_owned() } else { matcher.to_owned() }
}

fn runs_label(is_async: bool) -> &'static str {
    if is_async { "In the background; it can't block or steer the chat" } else { "Before the chat goes on" }
}

fn timeout_label(seconds: u32) -> String {
    format!("{seconds} s")
}

fn failure_label(fail_closed: bool) -> &'static str {
    if fail_closed { "Blocks the tool" } else { "Lets the tool run" }
}

fn env_label(names: &[String]) -> String {
    if names.is_empty() { "Default only".to_owned() } else { names.join(", ") }
}

fn fact_row(key: &str, label: &str, value: &str, previous: Option<&str>, mono: bool, p: &Pal, t: &Type) -> El {
    let changed = previous.is_some_and(|prev| prev != value);
    let val_font = if mono { t.small.family(t.code.family) } else { t.small };
    let display = if let (true, Some(prev)) = (changed, previous) {
        format!("Before: {prev} After: {value}")
    } else {
        value.to_owned()
    };
    row()
        .key(key)
        .gap(12.0)
        .w_full()
        .child(text(label).font(t.small).color(p.text3).w(96.0).nowrap())
        .child(text(display).font(val_font).color(p.text).wrap().grow(1.0).min_w(0.0))
}

fn code_well(key: &str, label: &str, content: &str, p: &Pal, t: &Type) -> El {
    let mono = t.small.family(t.code.family);
    col().key(key).w_full().gap(4.0).child(text(label).font(t.small_strong).color(p.text2)).child(
        col()
            .key(format!("{key}-well"))
            .role("group")
            .label(label)
            .focusable(true)
            .w_full()
            .px(12.0)
            .py(8.0)
            .squircle(WELL_RADIUS)
            .fill(p.well)
            .child(text(content).font(mono).color(p.text).wrap()),
    )
}

pub fn hook_proposal_view(details: &HookProposalDetails, p: &Pal, t: &Type) -> El {
    let prev = details.previous.as_ref();
    let mut grid = col()
        .key("hook-proposal-facts")
        .w_full()
        .gap(4.0)
        .px(12.0)
        .py(8.0)
        .squircle(WELL_RADIUS)
        .fill(p.well)
        .child(fact_row("hook-fact-name", "Name", &details.name, None, false, p, t))
        .child(fact_row("hook-fact-runs-in", "Runs in", &details.scope_label, None, false, p, t))
        .child(fact_row("hook-fact-event", "Event", &details.hook.event, prev.map(|pr| pr.event.as_str()), true, p, t));

    if event_uses_matcher(&details.hook.event) || prev.is_some_and(|pr| event_uses_matcher(&pr.event)) {
        let cur_m = if event_uses_matcher(&details.hook.event) {
            matcher_label(&details.hook.matcher)
        } else {
            "Everything".to_owned()
        };
        let prev_m = prev
            .map(|pr| if event_uses_matcher(&pr.event) { matcher_label(&pr.matcher) } else { "Everything".to_owned() });
        grid = grid.child(fact_row("hook-fact-matches", "Matches", &cur_m, prev_m.as_deref(), true, p, t));
    }

    let cur_timeout = timeout_label(details.hook.timeout_seconds);
    let prev_timeout = prev.map(|pr| timeout_label(pr.timeout_seconds));
    grid = grid.child(fact_row("hook-fact-timeout", "Time limit", &cur_timeout, prev_timeout.as_deref(), false, p, t));

    if details.hook.r#async || prev.is_some_and(|pr| pr.r#async) {
        grid = grid.child(fact_row(
            "hook-fact-runs",
            "Runs",
            runs_label(details.hook.r#async),
            prev.map(|pr| runs_label(pr.r#async)),
            false,
            p,
            t,
        ));
    }

    if details.hook.event == "PreToolUse" || prev.is_some_and(|pr| pr.event == "PreToolUse") {
        grid = grid.child(fact_row(
            "hook-fact-fails",
            "If it fails",
            failure_label(details.hook.fail_closed),
            prev.map(|pr| failure_label(pr.fail_closed)),
            false,
            p,
            t,
        ));
    }

    let cur_env = env_label(&details.hook.env_allow);
    let prev_env = prev.map(|pr| env_label(&pr.env_allow));
    grid = grid
        .child(fact_row("hook-fact-env", "Environment", &cur_env, prev_env.as_deref(), true, p, t))
        .child(fact_row("hook-fact-digest", "Digest", &details.digest_prefix, None, true, p, t));

    let mut body = col().key("approval-summary").w_full().mt(10.0).gap(10.0).child(grid);

    let command_changed = prev.is_some_and(|pr| pr.command != details.hook.command);
    if let (true, Some(pr)) = (command_changed, prev) {
        body = body.child(code_well("hook-current-command", "Current command", &pr.command, p, t)).child(code_well(
            "hook-new-command",
            "New command",
            &details.hook.command,
            p,
            t,
        ));
    } else {
        let label = if details.action == "delete" { "Command to delete" } else { "Complete command" };
        body = body.child(code_well("hook-complete-command", label, &details.hook.command, p, t));
    }

    if !details.script_files.is_empty() {
        let mut list = col()
            .key("hook-script-files")
            .role("list")
            .label("Script files")
            .w_full()
            .gap(4.0)
            .px(12.0)
            .py(8.0)
            .squircle(WELL_RADIUS)
            .fill(p.well);
        let mono = t.small.family(t.code.family);
        for (idx, file) in details.script_files.iter().enumerate() {
            list = list.child(
                row()
                    .key(format!("hook-script-file-{idx}"))
                    .role("listitem")
                    .child(text(file).font(mono).color(p.text).wrap()),
            );
        }
        body = body.child(
            col().w_full().gap(6.0).child(text("Script files").font(t.small_strong).color(p.text)).child(list).child(
                text("Editing one of these files asks you to approve the hook again.")
                    .font(t.small)
                    .color(p.text2)
                    .wrap(),
            ),
        );
    }

    if details.script_coverage.as_deref() == Some("partial") {
        let warn = p.status(Tone::Warning);
        body = body.child(
            col()
                .key("hook-script-partial-note")
                .role("note")
                .w_full()
                .gap(4.0)
                .px(12.0)
                .py(8.0)
                .squircle(WELL_RADIUS)
                .fill(warn.surface)
                .child(
                    text("Aiden can’t check every file this command runs")
                        .font(t.small_strong)
                        .color(warn.ink)
                        .wrap(),
                )
                .child(
                    text("It also runs something Aiden can’t follow to a file, such as a script started through cd, source, npx or npm run. Editing that won’t ask you to approve the hook again.")
                        .font(t.small)
                        .color(warn.ink)
                        .wrap(),
                ),
        );
    }

    if !details.warnings.is_empty() {
        let warn = p.status(Tone::Warning);
        let mut wlist = col()
            .key("hook-warnings")
            .role("list")
            .label("Warnings")
            .w_full()
            .gap(4.0)
            .px(12.0)
            .py(8.0)
            .squircle(WELL_RADIUS)
            .fill(warn.surface);
        for (idx, w) in details.warnings.iter().enumerate() {
            wlist = wlist.child(
                // A full-width item, so a long warning wraps inside the well instead of overflowing.
                col()
                    .key(format!("hook-warning-{idx}"))
                    .role("listitem")
                    .w_full()
                    .min_w(0.0)
                    .child(text(w).font(t.small).color(warn.ink).wrap()),
            );
        }
        body = body.child(wlist);
    }

    body.child(text(HOOK_PROPOSAL_APPROVAL_FOOTER).font(t.small).color(p.text3).wrap())
}
